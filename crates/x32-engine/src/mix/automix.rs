//! X32 automixer (X03B): Dugan-style gain sharing on input channels 1-8 in two groups, X and Y.
//!
//! Adapted from wing-simulator wing-engine `fx.rs` (`RackHost::automix`, `sum_automix`) @ 957b406:
//! same law and time constants; the cross-channel sum is double-buffered by cycle parity here
//! instead of being summed by a later graph node.
//!
//! # What the console does (evidence)
//!
//! * Firmware 3.0 added "automixing with Dugan-style gain sharing on two independent groups" to the
//!   processing of input channels 1-8 (Behringer X32 V3.0 release announcement, as reported by
//!   Gotham Sound "X32 Will Mix For You" and techietalk.co.uk "Behringer X32 V3 firmware major leap
//!   forwards", 2016: "provides more gain to the main speaker, while other open mics are
//!   attenuated ... without any gating/ducking artefacts"). \[W]
//! * Parameters (X32-Edit schema, `data/schema/x32.json`): `/config/amixenable X Y` (OFF/ON, scene
//!   default ON ON), `/ch/01..08/automix group` OFF/X/Y and `weight` -12..+12 dB (49 steps);
//!   `/ch/09..32/automix group` only offers OFF. \[S]
//! * Meter: `/meters/16` ends with 8 automix words, int16 `log2(gain) * 256` (protocol.md 7.3),
//!   fed from [`crate::meters::automix_cell`] (gain reduction in dB) through
//!   [`crate::params::telemetry_kind::AUTOMIX_GR_DB`] (block = channel `0..8`). \[L]
//!
//! # Law (Dugan gain sharing, constant total power)
//!
//! Each member `i` of an enabled group detects the mean-square power `P_i` of its own signal
//! (per-sample one-pole average over [`ATTACK_S`], then held with a [`RELEASE_S`] decay: fast
//! rise, slow fall), weights it by `10^(w_i/10)` and takes the gain
//!
//! ```text
//! g_i = sqrt(Pw_i / sum_j Pw_j)          Pw_i = P_i * 10^(w_i / 10) + FLOOR
//! ```
//!
//! so `sum_i g_i^2 = 1` (the "number of open mics" stays 1, NOM = 1): one talker gets ~0 dB and
//! the silent members are attenuated by their level difference; two equal talkers get -3 dB each,
//! N equal ones `-10 log10 N`. Background noise shares the same way, which is the classic
//! gain-sharing "last mic hold": when everybody stops the gains freeze at the noise-floor share
//! (the release time constant keeps the last talker up briefly), nothing gates. A silent group
//! ([`FLOOR`]) shares equally. A disabled group (`/config/amixenable`) and non-members pass at
//! unity. \[I] constants, hardware check in the task Log.
//!
//! # Where in the strip ([`crate::strip::StripNode`])
//!
//! signal-flow.md 3.1 places the automix gain after the `PRE` tap, before mute / fader: the
//! detector reads the strip's `PRE` signal (whole chain, pre-fader, so the fader does not change
//! the share, as with a Dugan unit in the channel insert) and the gain multiplies the post-fader
//! path (`POST`, the pan taps, so LR / M/C / post-fader sends). Pre-fader sends (monitors) are not
//! automixed \[I]. An effectively muted member stops contributing to its group's sum
//! ([`MUTE_LEAVES_GROUP`], as a Dugan channel mute does) but keeps tracking its own share so an
//! unmute does not jump.
//!
//! # RT and determinism
//!
//! Channels 1-8 run in parallel in one graph level. Member `k` publishes `Pw_k` into
//! [`AutomixShared`] slot `cycle & 1` and sums the other members' slot `(cycle - 1) & 1`: their
//! levels of the previous block (1.3 ms at 48 kHz / 64; the audio is not delayed). No slot is read
//! and written in the same cycle, so the result does not depend on the thread schedule. Group
//! membership is written in `set_param` (driver thread, between cycles). The gain moves linearly
//! across each block. No allocation, locks or syscalls.

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::Arc;

use crate::graph::ProcessCtx;

/// Automix channels (input channels 1-8).
pub const CHANNELS: usize = 8;
/// Detector averaging (attack) time constant (s).
pub const ATTACK_S: f32 = 0.005;
/// Detector release time constant (s).
pub const RELEASE_S: f32 = 0.1;
/// Weighted-power floor (-100 dBFS^2) so a silent group shares equally.
pub const FLOOR: f32 = 1e-10;
/// Weight range, dB (`/ch/NN/automix/weight`).
pub const WEIGHT_DB: f32 = 12.0;
/// An effectively muted member leaves its group's sum \[I].
pub const MUTE_LEAVES_GROUP: bool = true;

/// Parameter numbers (block [`crate::strip::block::MIX`] of channel 1-8 nodes).
pub mod param {
    /// `/ch/NN/automix/group`: 0 OFF, 1 X, 2 Y.
    pub const GROUP: u16 = crate::strip::param::AUTOMIX_GROUP;
    /// `/ch/NN/automix/weight`, dB.
    pub const WEIGHT: u16 = crate::strip::param::AUTOMIX_WEIGHT;
    /// `/config/amixenable/X` (`+ 0`) and `/Y` (`+ 1`), 0/1 (fan-out to ch 1-8).
    pub const ENABLE: u16 = crate::strip::param::AUTOMIX_ENABLE;
}

/// Cross-channel state of the automixer (one per console, shared by channels 1-8).
#[derive(Debug)]
pub struct AutomixShared {
    /// Group of each channel (0 none, 1 X, 2 Y).
    group: [AtomicU8; CHANNELS],
    /// Weighted power `Pw` (f32 bits) per cycle parity and channel (0: not contributing).
    level: [[AtomicU32; CHANNELS]; 2],
    sample_rate: f32,
}

impl AutomixShared {
    /// A fresh automixer (no members) at `sample_rate`. Allocates (control thread).
    pub fn new(sample_rate: f32) -> Arc<Self> {
        Arc::new(Self {
            group: Default::default(),
            level: Default::default(),
            sample_rate,
        })
    }

    /// Group of channel `k` (0 none, 1 X, 2 Y).
    pub fn group(&self, k: usize) -> u8 {
        self.group[k].load(Relaxed)
    }

    /// Weighted level of the members of `group` other than `k`, from cycle parity `parity`.
    #[inline]
    fn others(&self, group: u8, k: usize, parity: usize) -> f32 {
        let mut t = 0.0;
        for j in 0..CHANNELS {
            if j != k && self.group[j].load(Relaxed) == group {
                t += f32::from_bits(self.level[parity][j].load(Relaxed));
            }
        }
        t
    }
}

/// The automixer of one channel (`0..CHANNELS`); owned by its strip node.
#[derive(Debug)]
pub struct Automix {
    shared: Arc<AutomixShared>,
    ch: usize,
    group: u8,
    /// Linear power weight `10^(w/10)`.
    weight: f32,
    enable: [bool; 2],
    /// Per-sample mean-square average.
    ms: f32,
    /// Coefficient of the per-sample average.
    avg: f32,
    env: f32,
    /// Gain at the end of the last block.
    gain: f32,
    sample_rate: f32,
    coef_len: usize,
    rel: f32,
}

impl Automix {
    /// Channel `ch` (`0..CHANNELS`) of `shared`. Groups start enabled (scene default
    /// `/config/amixenable ON ON`), the channel in no group.
    pub fn new(shared: Arc<AutomixShared>, ch: usize) -> Self {
        assert!(ch < CHANNELS, "automix channel out of range");
        let sample_rate = shared.sample_rate;
        Self {
            shared,
            ch,
            group: 0,
            weight: 1.0,
            enable: [true; 2],
            ms: 0.0,
            avg: 1.0 - (-1.0 / (sample_rate.max(1.0) * ATTACK_S)).exp(),
            env: 0.0,
            gain: 1.0,
            sample_rate,
            coef_len: 0,
            rel: 1.0,
        }
    }

    /// True if `p` is an automix parameter number ([`param`]).
    #[inline]
    pub fn handles(p: u16) -> bool {
        (param::GROUP..=param::ENABLE + 1).contains(&p)
    }

    /// Apply a parameter ([`param`]); RT driver thread between cycles.
    pub fn set_param(&mut self, p: u16, value: f32) {
        match p {
            param::GROUP => {
                let g = if value.is_finite() {
                    value.round().clamp(0.0, 2.0) as u8
                } else {
                    0
                };
                if g != self.group {
                    self.group = g;
                    self.shared.group[self.ch].store(g, Relaxed);
                    for lv in &self.shared.level {
                        lv[self.ch].store(0, Relaxed);
                    }
                }
            }
            param::WEIGHT if value.is_finite() => {
                self.weight = 10f32.powf(value.clamp(-WEIGHT_DB, WEIGHT_DB) * 0.1);
            }
            p if p == param::ENABLE || p == param::ENABLE + 1 => {
                self.enable[(p - param::ENABLE) as usize] = value >= 0.5;
            }
            _ => {}
        }
    }

    /// Channel index `0..CHANNELS`.
    pub fn channel(&self) -> usize {
        self.ch
    }

    /// Group (0 none, 1 X, 2 Y).
    pub fn group(&self) -> u8 {
        self.group
    }

    /// Current gain (linear, end of the last block).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Current gain reduction in dB (>= 0), what `/meters/16` shows.
    pub fn gain_reduction_db(&self) -> f32 {
        (-20.0 * self.gain.max(1e-30).log10()).max(0.0)
    }

    /// One block: detect on `pre` (the strip's `PRE` signal), publish this channel's level,
    /// compute the gain and multiply it (ramped from the previous block's) into every buffer of
    /// `outs`. `muted` = the strip's effective mute. RT-safe.
    pub fn process(&mut self, ctx: &ProcessCtx, pre: &[f32], muted: bool, outs: &mut [&mut [f32]]) {
        let n = pre.len();
        if n == 0 {
            return;
        }
        if n != self.coef_len {
            self.coef_len = n;
            let blk = n as f32 / self.sample_rate.max(1.0);
            self.rel = 1.0 - (-blk / RELEASE_S).exp();
        }
        let (mut ms, a) = (self.ms, self.avg);
        for x in pre {
            ms += a * (x * x - ms);
        }
        if !ms.is_finite() {
            ms = 0.0;
        }
        self.ms = ms;
        if ms > self.env {
            self.env = ms;
        } else {
            self.env += self.rel * (ms - self.env);
        }

        let parity = (ctx.cycle & 1) as usize;
        let own = self.env * self.weight + FLOOR;
        let contributes = self.group != 0 && !(muted && MUTE_LEAVES_GROUP);
        let published = if contributes { own } else { 0.0 };
        self.shared.level[parity][self.ch].store(published.to_bits(), Relaxed);

        let target = match self.group {
            g @ (1 | 2) if self.enable[g as usize - 1] => {
                let others = self.shared.others(g, self.ch, parity ^ 1);
                (own / (own + others)).sqrt().min(1.0)
            }
            _ => 1.0,
        };
        let (g0, step) = (self.gain, (target - self.gain) / n as f32);
        self.gain = target;
        if step == 0.0 {
            if target != 1.0 {
                for o in outs.iter_mut() {
                    o[..n].iter_mut().for_each(|x| *x *= target);
                }
            }
        } else {
            for o in outs.iter_mut() {
                for (i, x) in o[..n].iter_mut().enumerate() {
                    *x *= g0 + step * (i + 1) as f32;
                }
            }
        }
    }

    /// Reset the detector and gain (no allocation).
    pub fn reset(&mut self) {
        self.ms = 0.0;
        self.env = 0.0;
        self.gain = 1.0;
        for lv in &self.shared.level {
            lv[self.ch].store(0, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f32 = 48_000.0;
    const N: usize = 64;

    /// Eight automix channels driven like the graph does (all channels per cycle, cycle count
    /// from 1).
    struct Rig {
        am: Vec<Automix>,
        cycle: u64,
        out: Vec<Vec<f32>>,
    }

    impl Rig {
        fn new() -> Self {
            let sh = AutomixShared::new(FS);
            Self {
                am: (0..CHANNELS).map(|k| Automix::new(sh.clone(), k)).collect(),
                cycle: 0,
                out: vec![vec![0.0; N]; CHANNELS],
            }
        }
        fn set(&mut self, k: usize, p: u16, v: f32) {
            self.am[k].set_param(p, v);
        }
        fn all(&mut self, p: u16, v: f32) {
            (0..CHANNELS).for_each(|k| self.set(k, p, v));
        }
        /// Run `cycles` blocks of a sine at amplitude `amp[k]` (different frequencies).
        fn run(&mut self, cycles: usize, amp: [f32; CHANNELS], muted: [bool; CHANNELS]) {
            let mut buf = [0.0f32; N];
            for _ in 0..cycles {
                self.cycle += 1;
                let ctx = ProcessCtx {
                    cycle: self.cycle,
                    block_size: N,
                    sample_rate: FS,
                };
                // reverse order on odd cycles: the result must not depend on it
                for idx in 0..CHANNELS {
                    let k = if self.cycle % 2 == 1 {
                        CHANNELS - 1 - idx
                    } else {
                        idx
                    };
                    let t0 = (self.cycle as usize) * N;
                    for (i, x) in buf.iter_mut().enumerate() {
                        let ph = (t0 + i) as f32 * (1000.0 + 137.0 * k as f32) / FS;
                        *x = amp[k] * (std::f32::consts::TAU * ph).sin();
                    }
                    self.out[k].copy_from_slice(&buf);
                    let out = &mut self.out[k][..];
                    self.am[k].process(&ctx, &buf, muted[k], &mut [out]);
                }
            }
        }
        fn db(&self, k: usize) -> f32 {
            20.0 * self.am[k].gain().log10()
        }
    }

    const LIVE: [bool; CHANNELS] = [false; CHANNELS];

    fn amps(v: &[(usize, f32)]) -> [f32; CHANNELS] {
        let mut a = [0.0; CHANNELS];
        for &(k, x) in v {
            a[k] = x;
        }
        a
    }

    #[test]
    fn one_talker_takes_the_gain() {
        let mut r = Rig::new();
        (0..4).for_each(|k| r.set(k, param::GROUP, 1.0));
        r.run(
            400,
            amps(&[(0, 0.3), (1, 0.001), (2, 0.001), (3, 0.001)]),
            LIVE,
        );
        assert!(r.db(0) > -0.01, "{}", r.db(0));
        for k in 1..4 {
            // 50 dB below the talker -> ~50 dB down
            assert!((r.db(k) + 49.5).abs() < 1.0, "ch{k} {}", r.db(k));
        }
        // NOM = 1: constant total power
        let p: f32 = (0..4).map(|k| r.am[k].gain().powi(2)).sum();
        assert!((p - 1.0).abs() < 1e-3, "{p}");
        // non-members untouched
        assert_eq!(r.am[5].gain(), 1.0);
    }

    #[test]
    fn two_equal_talkers_minus_3_db() {
        let mut r = Rig::new();
        r.set(0, param::GROUP, 1.0);
        r.set(1, param::GROUP, 1.0);
        r.set(2, param::GROUP, 1.0);
        r.run(400, amps(&[(0, 0.2), (1, 0.2)]), LIVE);
        for k in 0..2 {
            assert!((r.db(k) + 3.01).abs() < 0.1, "ch{k} {}", r.db(k));
        }
        assert!(r.db(2) < -60.0);
    }

    #[test]
    fn silent_group_shares_equally() {
        let mut r = Rig::new();
        (0..4).for_each(|k| r.set(k, param::GROUP, 2.0));
        r.run(50, [0.0; CHANNELS], LIVE);
        for k in 0..4 {
            assert!((r.db(k) + 6.02).abs() < 0.05, "{}", r.db(k));
        }
    }

    #[test]
    fn weights_bias_the_share() {
        let mut r = Rig::new();
        r.set(0, param::GROUP, 1.0);
        r.set(1, param::GROUP, 1.0);
        r.set(0, param::WEIGHT, 6.0);
        r.run(400, amps(&[(0, 0.2), (1, 0.2)]), LIVE);
        let w = 10f32.powf(0.6);
        let want0 = 10.0 * (w / (w + 1.0)).log10();
        let want1 = 10.0 * (1.0 / (w + 1.0)).log10();
        assert!((r.db(0) - want0).abs() < 0.1, "{} vs {want0}", r.db(0));
        assert!((r.db(1) - want1).abs() < 0.1, "{} vs {want1}", r.db(1));
        // clamped to +-12 dB
        r.set(0, param::WEIGHT, 40.0);
        r.run(400, amps(&[(0, 0.2), (1, 0.2)]), LIVE);
        let w = 10f32.powf(1.2);
        assert!((r.db(1) - 10.0 * (1.0 / (w + 1.0)).log10()).abs() < 0.1);
    }

    #[test]
    fn groups_are_independent() {
        let mut r = Rig::new();
        (0..4).for_each(|k| r.set(k, param::GROUP, 1.0));
        (4..8).for_each(|k| r.set(k, param::GROUP, 2.0));
        // X: one talker; Y: two equal talkers
        r.run(
            400,
            amps(&[(0, 0.3), (4, 0.1), (5, 0.1), (1, 1e-4), (6, 1e-4)]),
            LIVE,
        );
        assert!(r.db(0) > -0.01);
        assert!((r.db(4) + 3.01).abs() < 0.1 && (r.db(5) + 3.01).abs() < 0.1);
        // a much louder X talker does not touch Y
        let y = r.db(4);
        r.run(
            400,
            amps(&[(0, 1.0), (1, 1.0), (4, 0.1), (5, 0.1), (6, 1e-4)]),
            LIVE,
        );
        assert!((r.db(4) - y).abs() < 0.01);
        assert!((r.db(0) + 3.01).abs() < 0.1);
    }

    #[test]
    fn disabled_group_is_unity_and_audio_follows_gain() {
        let mut r = Rig::new();
        (0..3).for_each(|k| r.set(k, param::GROUP, 1.0));
        r.run(400, amps(&[(0, 0.3), (1, 0.01)]), LIVE);
        assert!(r.db(1) < -20.0);
        r.all(param::ENABLE, 0.0); // X off
        r.run(2, amps(&[(0, 0.3), (1, 0.01)]), LIVE);
        for item in r.am.iter().take(CHANNELS) {
            assert_eq!((*item).gain(), 1.0);
            assert_eq!((*item).gain_reduction_db(), 0.0);
        }
        // unity passes the samples bit-exactly; Y enable does not affect X
        r.all(param::ENABLE + 1, 0.0);
        r.all(param::ENABLE, 1.0);
        r.run(400, amps(&[(0, 0.3), (1, 0.01)]), LIVE);
        let g = r.am[1].gain();
        assert!(g < 0.1);
        // the output carries the (steady) gain
        r.run(1, amps(&[(0, 0.3), (1, 0.01)]), LIVE);
        let t0 = (r.cycle as usize) * N;
        let ph = (t0 + 10) as f32 * 1137.0 / FS;
        let x = 0.01 * (std::f32::consts::TAU * ph).sin();
        assert!((r.out[1][10] - x * r.am[1].gain()).abs() < 1e-6);
        // leaving the group = unity
        r.set(1, param::GROUP, 0.0);
        r.run(1, amps(&[(0, 0.3), (1, 0.01)]), LIVE);
        assert_eq!(r.am[1].gain(), 1.0);
    }

    #[test]
    fn muted_member_leaves_the_sum() {
        let mut r = Rig::new();
        r.set(0, param::GROUP, 1.0);
        r.set(1, param::GROUP, 1.0);
        let mut m = LIVE;
        m[1] = true;
        r.run(400, amps(&[(0, 0.2), (1, 0.2)]), m);
        assert!(r.db(0) > -0.01, "{}", r.db(0));
        // the muted one still tracks its share (no jump on unmute)
        assert!((r.db(1) + 3.01).abs() < 0.1, "{}", r.db(1));
    }

    #[test]
    fn gain_ramps_without_steps() {
        let mut r = Rig::new();
        r.set(0, param::GROUP, 1.0);
        r.set(1, param::GROUP, 1.0);
        r.run(400, amps(&[(0, 0.2)]), LIVE);
        // ch 2 starts talking: ch 1's gain falls smoothly (attack), no block-to-block jump > 3 dB
        let mut last = r.db(0);
        for _ in 0..40 {
            r.run(1, amps(&[(0, 0.2), (1, 0.2)]), LIVE);
            assert!((r.db(0) - last).abs() < 3.0);
            last = r.db(0);
        }
        assert!((last + 3.01).abs() < 0.1);
        // gain reduction meter
        assert!((r.am[0].gain_reduction_db() - 3.01).abs() < 0.1);
    }
}
