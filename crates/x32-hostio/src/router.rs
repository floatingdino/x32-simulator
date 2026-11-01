//! Feeding host bridges from the X32 engine, with hot reconfiguration (X022).
//!
//! ```text
//!  control thread                                   RT thread (engine)
//!  RouterControl::publish(FeedSet) --pending-->      HostRouter::poll()      (start of a burst)
//!  RouterControl::collect()        <--retired--      HostRouter::push_block  (after each cycle)
//!                                                    HostRouter::end_burst   (end of a burst)
//! ```
//!
//! A [`FeedSet`] is everything the RT side needs for one routing configuration: one
//! [`Feed`] per host device (its [`BridgeProducer`] and, per bridged channel, the engine
//! [`Port`] to copy, or `None` for silence). Reconfiguration builds a complete new set on the
//! control thread (bridges, rings, resamplers: all allocation happens there) and hands it over
//! through a two-pointer mailbox. The RT side only swaps `Box` pointers: it adopts the pending set
//! and parks its previous one in the `retired` slot, from which the control thread frees it. If
//! the control thread has not collected the previous retired set yet, the RT side keeps its
//! current set until the next poll, so it never frees anything. No allocation, locks or
//! syscalls on the RT side (tested in `tests/router_alloc.rs`).
//!
//! **Keeping bridges across a reconfiguration (X066).** A device whose route did not change keeps
//! its bridge (ring, consumer, device IO) running: the new set carries an *inherited* feed
//! ([`Feed::inherit`]) naming the bridge by its [`Feed::id`] instead of a producer. The RT side
//! moves that producer from its current set into the new one when it adopts it ([`HostRouter::poll`]:
//! a pointer-sized move, no allocation), and [`RouterControl::publish`] does the same from a
//! superseded set the RT side never adopted. Only one set is ever pushed at a time, so the
//! producer stays single-owner.
//!
//! [`resolve`] maps an X32 output tap lane to the engine port that carries it: card, local, aux,
//! P16 and AES50 A/B outs come from X023's output router node; the control-room and phones
//! outputs are the monitor node's L/R (X038: solo bus or monitor source after dim / level).

use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering::*};
use std::sync::Arc;

use x32_engine::topology::{
    Topology, OUT_AES50A, OUT_AES50B, OUT_AUX, OUT_CARD, OUT_LOCAL, OUT_P16,
};
use x32_engine::Port;

use crate::bridge::BridgeProducer;
use crate::config::{Tap, TapChannel};
use crate::reference::ReferencePlayer;

/// The engine port carrying `t`, or `None` when the engine does not produce that output yet
/// (the lane then plays silence).
pub fn resolve(topo: &Topology, t: TapChannel) -> Option<Port> {
    if t.lane == 0 || t.lane > t.tap.width() {
        return None;
    }
    let lane = (t.lane - 1) as usize;
    let out = |base: usize| Some(Port::node(topo.output, (base + lane) as u32));
    match t.tap {
        Tap::CardOut => out(OUT_CARD),
        Tap::LocalOut => out(OUT_LOCAL),
        Tap::AuxOut => out(OUT_AUX),
        Tap::P16 => out(OUT_P16),
        Tap::Aes50A => out(OUT_AES50A),
        Tap::Aes50B => out(OUT_AES50B),
        Tap::ControlRoom | Tap::Phones => Some(Port::node(topo.monitor, lane as u32)),
    }
}

/// One host bridge fed by the engine.
pub struct Feed {
    /// Identifies the bridge across feed sets (0 = not inheritable).
    id: u64,
    /// `None` until an inherited feed has taken its producer over (module docs).
    producer: Option<BridgeProducer>,
    ports: Box<[Option<Port>]>,
    /// Per bridged channel: 1 / 2 = control-room or phones L / R (the lanes a reference track
    /// replaces, X056), 0 = any other output.
    monitor: Box<[u8]>,
}

impl Feed {
    /// A feed: bridged channel `i` carries `ports[i]` (`None`: silence).
    ///
    /// # Panics
    /// If `ports.len()` differs from the producer's channel count.
    pub fn new(producer: BridgeProducer, ports: Vec<Option<Port>>) -> Self {
        assert_eq!(
            producer.channels(),
            ports.len(),
            "one port per bridged channel"
        );
        let monitor = vec![0; ports.len()].into_boxed_slice();
        Self {
            id: 0,
            producer: Some(producer),
            ports: ports.into_boxed_slice(),
            monitor,
        }
    }

    /// Feed whose channels carry the tap lanes `taps`, resolved against `topo`.
    pub fn for_taps(producer: BridgeProducer, topo: &Topology, taps: &[TapChannel]) -> Self {
        let mut f = Self::new(producer, taps.iter().map(|&t| resolve(topo, t)).collect());
        f.monitor = Self::monitor_of(taps);
        f
    }

    /// A feed that takes over the producer of the feed with this `id` in the set the RT side
    /// feeds when it adopts this feed's set (module docs); `ports` as in [`new`](Self::new).
    /// A producer with another channel count than `ports` is not taken over.
    pub fn inherit(id: u64, ports: Vec<Option<Port>>) -> Self {
        assert_ne!(id, 0, "inheritable feeds have an id");
        Self {
            id,
            producer: None,
            monitor: vec![0; ports.len()].into_boxed_slice(),
            ports: ports.into_boxed_slice(),
        }
    }

    /// [`inherit`](Self::inherit) with the tap lanes `taps` as in [`for_taps`](Self::for_taps).
    pub fn inherit_for_taps(id: u64, topo: &Topology, taps: &[TapChannel]) -> Self {
        let mut f = Self::inherit(id, taps.iter().map(|&t| resolve(topo, t)).collect());
        f.monitor = Self::monitor_of(taps);
        f
    }

    fn monitor_of(taps: &[TapChannel]) -> Box<[u8]> {
        taps.iter()
            .map(|t| {
                if matches!(t.tap, Tap::ControlRoom | Tap::Phones) && (1..=2).contains(&t.lane) {
                    t.lane as u8
                } else {
                    0
                }
            })
            .collect()
    }

    /// Give the feed an id so a later set can inherit its bridge ([`Feed::inherit`]).
    pub fn with_id(mut self, id: u64) -> Self {
        self.id = id;
        self
    }

    /// The bridge id (0 = not inheritable).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Take over the producer of the feed with the same id in `from`, if this feed has none.
    /// Pointer moves only (RT-safe).
    fn inherit_from(&mut self, from: &mut FeedSet) {
        if self.producer.is_some() || self.id == 0 {
            return;
        }
        if let Some(f) = from.feeds.iter_mut().find(|f| {
            f.id == self.id
                && f.producer
                    .as_ref()
                    .is_some_and(|p| p.channels() == self.ports.len())
        }) {
            self.producer = f.producer.take();
        }
    }

    /// Per bridged channel: 1 / 2 = control-room or phones L / R, 0 = other.
    pub fn monitor_lanes(&self) -> &[u8] {
        &self.monitor
    }

    /// The bridge producer (`None`: an inherited feed before its set was adopted, or one
    /// whose bridge was gone).
    pub fn producer(&self) -> Option<&BridgeProducer> {
        self.producer.as_ref()
    }

    /// Engine port per bridged channel.
    pub fn ports(&self) -> &[Option<Port>] {
        &self.ports
    }
}

/// A complete routing configuration for the RT side (built on the control thread).
#[derive(Default)]
pub struct FeedSet {
    feeds: Vec<Feed>,
    generation: u64,
}

impl FeedSet {
    /// A set of feeds.
    pub fn new(feeds: Vec<Feed>) -> Self {
        Self {
            feeds,
            generation: 0,
        }
    }

    /// The feeds.
    pub fn feeds(&self) -> &[Feed] {
        &self.feeds
    }

    /// Generation assigned by [`RouterControl::publish`] (0 = initial set).
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

struct Mailbox {
    pending: AtomicPtr<FeedSet>,
    retired: AtomicPtr<FeedSet>,
}

impl Mailbox {
    fn take(slot: &AtomicPtr<FeedSet>) -> Option<Box<FeedSet>> {
        let p = slot.swap(ptr::null_mut(), AcqRel);
        // SAFETY: the slots only ever hold pointers from Box::into_raw; the swap moved
        // ownership to us.
        (!p.is_null()).then(|| unsafe { Box::from_raw(p) })
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        drop(Self::take(&self.pending));
        drop(Self::take(&self.retired));
    }
}

/// Create a router: the control half and the RT half starting with `initial`. `max_block` is
/// the largest block [`HostRouter::push_block`] will be called with (sizes the silence buffer).
pub fn router(initial: FeedSet, max_block: usize) -> (RouterControl, HostRouter) {
    let mb = Arc::new(Mailbox {
        pending: AtomicPtr::new(ptr::null_mut()),
        retired: AtomicPtr::new(ptr::null_mut()),
    });
    let applied = Arc::new(AtomicU64::new(initial.generation));
    (
        RouterControl {
            mb: mb.clone(),
            applied: applied.clone(),
            next: initial.generation + 1,
        },
        HostRouter {
            mb,
            applied,
            current: Box::new(initial),
            silence: vec![0.0; max_block.max(1)].into_boxed_slice(),
            reference: None,
        },
    )
}

/// Control half of a router (allocates and frees; never on the RT thread).
pub struct RouterControl {
    mb: Arc<Mailbox>,
    applied: Arc<AtomicU64>,
    next: u64,
}

impl RouterControl {
    /// Hand `set` to the RT side (adopted at its next [`HostRouter::poll`]). A previously
    /// published set the RT side has not adopted yet is taken back first: `set`'s inherited
    /// feeds take over its producers, the rest is dropped here. Frees a retired set. Returns
    /// the generation of `set`.
    pub fn publish(&mut self, mut set: FeedSet) -> u64 {
        self.collect();
        if let Some(mut old) = Mailbox::take(&self.mb.pending) {
            for f in set.feeds.iter_mut() {
                f.inherit_from(&mut old);
            }
        }
        set.generation = self.next;
        self.next += 1;
        let p = Box::into_raw(Box::new(set));
        // The pending slot is empty (taken above; only this side fills it).
        let old = self.mb.pending.swap(p, AcqRel);
        debug_assert!(old.is_null());
        self.next - 1
    }

    /// Free the set the RT side retired, if any. Returns whether there was one.
    pub fn collect(&self) -> bool {
        Mailbox::take(&self.mb.retired).is_some()
    }

    /// Generation the RT side is currently feeding.
    pub fn applied(&self) -> u64 {
        self.applied.load(Acquire)
    }

    /// Whether the RT side has adopted generation `generation` (or a newer one).
    pub fn is_applied(&self, generation: u64) -> bool {
        self.applied() >= generation
    }
}

/// RT half of a router: owned by the engine thread. All methods are RT-safe.
pub struct HostRouter {
    mb: Arc<Mailbox>,
    applied: Arc<AtomicU64>,
    current: Box<FeedSet>,
    silence: Box<[f32]>,
    reference: Option<ReferencePlayer>,
}

impl HostRouter {
    /// Play a reference track on the control-room / phones lanes ([`crate::reference`], X056).
    /// Control thread, before the router moves to the RT thread.
    pub fn set_reference(&mut self, player: Option<ReferencePlayer>) {
        self.reference = player;
    }

    /// Adopt a newly published set, if any (call at the start of a burst, before the first
    /// [`push_block`](Self::push_block)). Returns whether the set changed. RT-safe: moves
    /// pointers only; if the previously retired set has not been collected yet the switch waits.
    #[inline]
    pub fn poll(&mut self) -> bool {
        if self.mb.pending.load(Relaxed).is_null() || !self.mb.retired.load(Acquire).is_null() {
            return false;
        }
        let p = self.mb.pending.swap(ptr::null_mut(), AcqRel);
        if p.is_null() {
            return false;
        }
        // SAFETY: published by RouterControl::publish via Box::into_raw; the swap moved
        // ownership to us.
        let mut new = unsafe { Box::from_raw(p) };
        // Unchanged devices keep their bridge (module docs): move the producers over.
        for f in new.feeds.iter_mut() {
            f.inherit_from(&mut self.current);
        }
        let gen = new.generation;
        let old = std::mem::replace(&mut self.current, new);
        // Only this thread fills `retired`, and it was empty above.
        self.mb.retired.store(Box::into_raw(old), Release);
        self.applied.store(gen, Release);
        true
    }

    /// Push one engine block of `frames` frames: bridged channel `i` of each feed gets
    /// `port(ports[i])`, or silence. Unstamped (the burst is stamped by
    /// [`end_burst`](Self::end_burst)). RT-safe.
    #[inline]
    pub fn push_block<'a>(&mut self, frames: usize, port: impl Fn(Port) -> &'a [f32]) {
        if self.current.feeds.is_empty() {
            return;
        }
        let frames = frames.min(self.silence.len());
        let silence = &self.silence[..frames];
        // reference A/B (X056): replaces the monitor on the cr / phones lanes only
        let reference = self
            .reference
            .as_mut()
            .and_then(|r| r.render(frames, &port))
            .filter(|(l, r)| l.len() >= frames && r.len() >= frames);
        for f in self.current.feeds.iter_mut() {
            let (ports, mon) = (&f.ports, &f.monitor);
            let Some(producer) = f.producer.as_mut() else {
                continue;
            };
            producer.push_with(frames, 0, |i| match (ports[i], mon[i], reference) {
                (Some(_), 1, Some((l, _))) => l,
                (Some(_), 2, Some((_, r))) => r,
                (Some(p), _, _) => port(p),
                (None, _, _) => silence,
            });
        }
    }

    /// End of a burst (one driver IO cycle's worth of blocks): stamp every bridge with host
    /// time `now_ns` and report the burst size (see [`BridgeProducer::end_burst`]). RT-safe.
    #[inline]
    pub fn end_burst(&mut self, now_ns: u64, burst_frames: usize) {
        for f in self
            .current
            .feeds
            .iter_mut()
            .filter_map(|f| f.producer.as_mut())
        {
            f.end_burst(now_ns, burst_frames);
        }
    }

    /// Whether the current set has no feeds.
    pub fn is_empty(&self) -> bool {
        self.current.feeds.is_empty()
    }

    /// The current set.
    pub fn current(&self) -> &FeedSet {
        &self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{bridge, BridgeConfig};
    use crate::config::{parse_tap, LEFT, RIGHT};
    use x32_engine::{Console, ConsoleConfig, EngineConfig};

    fn console() -> Console {
        Console::placeholder(ConsoleConfig {
            engine: EngineConfig {
                workers: 0,
                rt_workers: false,
                ..EngineConfig::default()
            },
            ..ConsoleConfig::default()
        })
        .unwrap()
    }

    #[test]
    fn resolves_x32_outputs() {
        let c = console();
        let topo = c.topology();
        let tc = |tap, lane| TapChannel { tap, lane };
        assert_eq!(
            resolve(topo, tc(Tap::CardOut, 31)),
            Some(Port::node(topo.output, (OUT_CARD + 30) as u32))
        );
        assert_eq!(
            resolve(topo, tc(Tap::LocalOut, 16)),
            Some(Port::node(topo.output, (OUT_LOCAL + 15) as u32))
        );
        assert_eq!(
            resolve(topo, tc(Tap::AuxOut, 1)),
            Some(Port::node(topo.output, OUT_AUX as u32))
        );
        for (t, base) in [
            (Tap::Aes50A, OUT_AES50A),
            (Tap::Aes50B, OUT_AES50B),
            (Tap::P16, OUT_P16),
        ] {
            assert_eq!(
                resolve(topo, tc(t, 2)),
                Some(Port::node(topo.output, (base + 1) as u32))
            );
        }
        // control room and phones: the monitor node (X038)
        assert_eq!(
            resolve(topo, tc(Tap::ControlRoom, LEFT)),
            Some(Port::node(topo.monitor, 0))
        );
        assert_eq!(
            resolve(topo, tc(Tap::Phones, RIGHT)),
            Some(Port::node(topo.monitor, 1))
        );
        assert_eq!(resolve(topo, tc(Tap::CardOut, 0)), None);
        assert_eq!(resolve(topo, tc(Tap::CardOut, 33)), None);
        // every resolvable lane is a real port of the built graph
        for t in crate::config::ALL_TAPS {
            for l in t.lanes() {
                if let Some(p) = resolve(topo, l) {
                    assert_eq!(c.port(p).len(), c.block());
                }
            }
        }
    }

    /// Card in 31/32 -> placeholder console (unity) -> card out 31/32 -> router -> bridge
    /// consumer: the bridged audio is the card input; `cr.L` carries the monitor (ch 31 PFL).
    #[test]
    fn feeds_card_outs_into_a_bridge() {
        let mut c = console();
        let taps: Vec<TapChannel> = parse_tap("card/31-32+cr.L").unwrap();
        let (producer, mut consumer) = bridge(BridgeConfig {
            channels: 3,
            ..BridgeConfig::default()
        });
        let feed = Feed::for_taps(producer, c.topology(), &taps);
        let mon = c.topology().monitor;
        assert_eq!(feed.ports()[2], Some(Port::node(mon, 0)));
        // monitor: ch 31 PFL at unity (what the monitor composer sets for a solo)
        use x32_engine::mix::monitor::{input, param};
        use x32_engine::strip::{block, param::SEND};
        let tx = c.param_sender();
        for k in [input::PFL_L, input::PFL_R] {
            let i = input::strip(30, k) as u16;
            tx.set(mon, block::MIX, SEND + i, 1.0).unwrap();
        }
        tx.set(mon, block::MIX, param::LEVEL, 1.0).unwrap();
        let (_ctl, mut rt) = router(FeedSet::new(vec![feed]), 64);
        consumer.configure(48_000.0, 64);
        consumer.start();
        let mut t = 1_000_000u64;
        let mut got = [Vec::new(), Vec::new(), Vec::new()];
        for k in 0..200u64 {
            rt.poll();
            c.cycle(
                |ch, b| {
                    let v = match ch {
                        30 => 0.25,
                        31 => -0.5,
                        _ => 0.0,
                    };
                    b.fill(v);
                },
                |_, _| {},
            );
            rt.push_block(c.block(), |p| c.port(p));
            rt.end_burst(t, 64);
            consumer.render(64, t, |_frame, s| {
                if k > 150 {
                    for (ch, &x) in s.iter().enumerate() {
                        got[ch].push(x);
                    }
                }
            });
            t += 1_333_333;
        }
        assert!(!got[0].is_empty());
        assert!(
            got[0].iter().all(|&x| (x - 0.25).abs() < 1e-3),
            "{:?}",
            &got[0][..8]
        );
        assert!(got[1].iter().all(|&x| (x + 0.5).abs() < 1e-3));
        assert!(got[2].iter().all(|&x| (x - 0.25).abs() < 1e-3));
    }

    #[test]
    fn hot_swap_hands_sets_over_without_rt_frees() {
        let mk = |n: usize| {
            let feeds = (0..n)
                .map(|_| {
                    let (p, _c) = bridge(BridgeConfig::default());
                    Feed::new(p, vec![None, None])
                })
                .collect();
            FeedSet::new(feeds)
        };
        let (mut ctl, mut rt) = router(FeedSet::default(), 64);
        assert!(rt.is_empty() && ctl.applied() == 0);
        assert!(!rt.poll());
        let g1 = ctl.publish(mk(1));
        assert!(!ctl.is_applied(g1));
        assert!(rt.poll());
        assert!(ctl.is_applied(g1));
        assert_eq!(rt.current().feeds().len(), 1);
        // a second publish before collecting: the RT side waits until the retired slot is free
        let g2 = ctl.publish(mk(2)); // publish collects the retired initial set first
        assert!(rt.poll());
        assert_eq!(rt.current().generation(), g2);
        let g3 = ctl.publish(mk(3));
        assert!(rt.poll());
        assert!(ctl.is_applied(g3));
        // retired occupied -> no switch
        let g4 = {
            let mut set = mk(4);
            set.generation = ctl.next;
            let p = Box::into_raw(Box::new(set));
            ctl.mb.pending.store(p, Release);
            ctl.next += 1;
            ctl.next - 1
        };
        assert!(!rt.poll(), "retired slot (g2's set) still occupied");
        assert!(ctl.collect());
        assert!(rt.poll());
        assert_eq!(rt.current().feeds().len(), 4);
        assert!(ctl.is_applied(g4));
        // superseded pending sets are dropped on the control side
        ctl.publish(mk(5));
        let g6 = ctl.publish(mk(6));
        assert!(rt.poll());
        assert_eq!(rt.current().generation(), g6);
        assert_eq!(rt.current().feeds().len(), 6);
        drop(rt);
        drop(ctl);
    }

    /// X066: a reconfiguration keeps an unchanged device's bridge: the inherited feed takes the
    /// producer over at the RT switch (and from a superseded, never adopted set), so the same
    /// ring keeps receiving and its consumer keeps playing; the replaced device's feed is gone.
    #[test]
    fn inherited_feeds_keep_their_bridge() {
        let c = console();
        let topo = c.topology();
        let cr: Vec<TapChannel> = parse_tap("cr").unwrap();
        let card: Vec<TapChannel> = parse_tap("card/1-2").unwrap();
        let (pa, mut ca) = bridge(BridgeConfig::default());
        let (pb, _cb) = bridge(BridgeConfig::default());
        let stats_a = pa.stats().clone();
        ca.configure(48_000.0, 64);
        ca.start();
        let set = FeedSet::new(vec![
            Feed::for_taps(pa, topo, &cr).with_id(1),
            Feed::for_taps(pb, topo, &card).with_id(2),
        ]);
        let (mut ctl, mut rt) = router(set, 64);
        let push = |rt: &mut HostRouter| {
            rt.push_block(64, |p| c.port(p));
            rt.end_burst(1, 64);
        };
        push(&mut rt);
        let before = ca.queued();
        assert_eq!(before, 64);
        // Device B replaced by C; A unchanged (inherited).
        let (pc, _cc) = bridge(BridgeConfig::default());
        ctl.publish(FeedSet::new(vec![
            Feed::inherit_for_taps(1, topo, &cr),
            Feed::for_taps(pc, topo, &card).with_id(3),
        ]));
        assert!(rt.poll());
        let cur = rt.current().feeds();
        assert!(cur.iter().all(|f| f.producer().is_some()));
        assert!(Arc::ptr_eq(cur[0].producer().unwrap().stats(), &stats_a));
        push(&mut rt);
        assert_eq!(ca.queued(), 128, "A keeps receiving");
        // Two publishes before the RT side switches: the second inherits through the first.
        ctl.publish(FeedSet::new(vec![
            Feed::inherit_for_taps(1, topo, &cr),
            Feed::inherit_for_taps(3, topo, &card),
        ]));
        ctl.publish(FeedSet::new(vec![Feed::inherit_for_taps(1, topo, &cr)]));
        assert!(rt.poll());
        let cur = rt.current().feeds();
        assert_eq!(cur.len(), 1);
        assert!(Arc::ptr_eq(cur[0].producer().unwrap().stats(), &stats_a));
        push(&mut rt);
        assert_eq!(ca.queued(), 192);
        // An id nobody has: the feed stays silent (no producer), nothing breaks.
        ctl.collect();
        ctl.publish(FeedSet::new(vec![Feed::inherit_for_taps(9, topo, &cr)]));
        assert!(rt.poll());
        assert!(rt.current().feeds()[0].producer().is_none());
        push(&mut rt);
        assert_eq!(ca.queued(), 192);
    }
}
