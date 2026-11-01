//! [`HostOutput`]: runs a [`BridgeConsumer`] in a HAL IO proc on a named device, and keeps it
//! running across device disconnects, sample-rate and buffer-size changes.
//!
//! Threads:
//! * HAL IO thread: [`io_proc`] -> [`BridgeConsumer::render`] -> device buffers. This thread is
//!   created by the HAL, runs with a time-constraint policy, and is already a member of the
//!   device's IO `os_workgroup`, so nothing needs joining there. [`HostOutput::io_workgroup`]
//!   hands the workgroup out for any helper thread that works on this device's deadline.
//! * Supervisor thread (non-RT): opens the device, and on HAL notifications (device list,
//!   `IsAlive`, nominal rate, buffer size) or a 500 ms poll, tears down and re-opens as needed.
//!
//! The consumer is owned by the supervisor and lent to the IO proc only between
//! `AudioDeviceStart` and `AudioDeviceStop` (which blocks until the IO proc has returned).

use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use super::device::{self, addr, check, CaError, DeviceInfo, DeviceWorkgroup};
use super::sys::*;
use crate::bridge::{BridgeConsumer, BridgeStats};

/// What to open.
#[derive(Debug, Clone, PartialEq)]
pub struct HostOutputConfig {
    /// Device name or UID (see [`device::find_output_device`]).
    pub device: String,
    /// 1-based device output channel for each bridge channel.
    pub device_channels: Vec<u16>,
    /// Optional IO buffer size request (frames).
    pub buffer_frames: Option<u32>,
}

/// Events for the supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Changed,
    Shutdown,
}

/// Per-open IO proc context (lives in a Box while the IO proc may run).
struct IoCtx {
    consumer: BridgeConsumer,
    /// For each bridge channel: (buffer index, channel offset in buffer, buffer channel count).
    map: Vec<(usize, usize, usize)>,
    expected_buffers: usize,
}

/// Currently open device.
struct Open {
    info: DeviceInfo,
    proc_id: AudioDeviceIOProcID,
    ctx: *mut IoCtx,
    listener: *mut Sender<Event>,
}

/// Device properties we watch while open.
const WATCHED: [u32; 3] = [
    kAudioDevicePropertyDeviceIsAlive,
    kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyBufferFrameSize,
];

/// Status shared with the [`HostOutput`] handle.
#[derive(Debug, Clone, Default)]
struct Shared {
    device: Option<DeviceInfo>,
    last_error: Option<String>,
}

/// A running host output. Dropping it stops the device IO and the supervisor.
pub struct HostOutput {
    tx: Sender<Event>,
    thread: Option<JoinHandle<()>>,
    stats: Arc<BridgeStats>,
    shared: Arc<Mutex<Shared>>,
}

impl HostOutput {
    /// Start the output. Fails only on invalid config; a missing device is retried in the
    /// background (see [`HostOutput::device`] / [`HostOutput::last_error`]). `wait` > 0 waits
    /// up to that long for the first open and returns its error, if any.
    pub fn start(
        cfg: HostOutputConfig,
        consumer: BridgeConsumer,
        wait: Duration,
    ) -> Result<Self, CaError> {
        if cfg.device_channels.len() != consumer.channels() {
            return Err(CaError {
                what: format!(
                    "{} device channels for a {}-channel bridge",
                    cfg.device_channels.len(),
                    consumer.channels()
                ),
                status: 0,
            });
        }
        if cfg.device_channels.contains(&0) {
            return Err(CaError {
                what: "device channels are 1-based".into(),
                status: 0,
            });
        }
        device::use_hal_notification_thread();
        let stats = consumer.stats().clone();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = mpsc::channel();
        let (first_tx, first_rx) = mpsc::channel();
        let sup = Supervisor {
            cfg,
            consumer: Some(consumer),
            open: None,
            tx: tx.clone(),
            shared: shared.clone(),
            first: Some(first_tx),
        };
        let thread = std::thread::Builder::new()
            .name("hostio-supervisor".into())
            .spawn(move || sup.run(rx))
            .map_err(|e| CaError {
                what: format!("spawn supervisor: {e}"),
                status: 0,
            })?;
        let out = Self {
            tx,
            thread: Some(thread),
            stats,
            shared,
        };
        if !wait.is_zero() {
            if let Ok(Err(e)) = first_rx.recv_timeout(wait) {
                return Err(e);
            }
        }
        Ok(out)
    }

    /// Bridge statistics.
    pub fn stats(&self) -> &Arc<BridgeStats> {
        &self.stats
    }

    /// The device currently open (None while disconnected).
    pub fn device(&self) -> Option<DeviceInfo> {
        self.shared.lock().ok()?.device.clone()
    }

    /// Last open error (cleared on success).
    pub fn last_error(&self) -> Option<String> {
        self.shared.lock().ok()?.last_error.clone()
    }

    /// The open device's IO workgroup (for helper threads working on its deadline).
    pub fn io_workgroup(&self) -> Option<DeviceWorkgroup> {
        DeviceWorkgroup::of_device(self.device()?.id)
    }
}

impl Drop for HostOutput {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Supervisor {
    cfg: HostOutputConfig,
    consumer: Option<BridgeConsumer>,
    open: Option<Open>,
    tx: Sender<Event>,
    shared: Arc<Mutex<Shared>>,
    first: Option<Sender<Result<(), CaError>>>,
}

// SAFETY: raw pointers in `Open` are owned by the supervisor and only shared with the HAL.
unsafe impl Send for Supervisor {}

unsafe extern "C" fn listener(
    _obj: AudioObjectID,
    _n: u32,
    _addrs: *const AudioObjectPropertyAddress,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: `client` is a Box<Sender<Event>> kept alive until the listener is removed.
    let tx = unsafe { &*(client as *const Sender<Event>) };
    let _ = tx.send(Event::Changed);
    0
}

impl Supervisor {
    fn run(mut self, rx: Receiver<Event>) {
        // System-wide device list listener.
        let sys_listener = Box::into_raw(Box::new(self.tx.clone()));
        let dev_addr = addr(
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: listener + client pointer stay valid until removed below.
        unsafe {
            AudioObjectAddPropertyListener(
                kAudioObjectSystemObject,
                &dev_addr,
                listener,
                sys_listener as *mut c_void,
            );
        }
        self.reconcile();
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Event::Changed) => {
                    // Coalesce bursts of notifications.
                    std::thread::sleep(Duration::from_millis(50));
                    while let Ok(e) = rx.try_recv() {
                        if e == Event::Shutdown {
                            self.close();
                            self.remove_sys_listener(sys_listener);
                            return;
                        }
                    }
                    self.reconcile();
                }
                Err(RecvTimeoutError::Timeout) => self.reconcile(),
            }
        }
        self.close();
        self.remove_sys_listener(sys_listener);
    }

    fn remove_sys_listener(&self, l: *mut Sender<Event>) {
        let dev_addr = addr(
            kAudioHardwarePropertyDevices,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: removing what we added; afterwards the HAL no longer calls it.
        unsafe {
            AudioObjectRemovePropertyListener(
                kAudioObjectSystemObject,
                &dev_addr,
                listener,
                l as *mut c_void,
            );
            drop(Box::from_raw(l));
        }
    }

    /// Make reality match the config: close a dead/changed device, open when available.
    fn reconcile(&mut self) {
        if let Some(o) = &self.open {
            let id = o.info.id;
            let changed = !device::is_alive(id)
                || !device::nominal_rate(id).is_ok_and(|r| (r - o.info.sample_rate).abs() <= 0.5)
                || device::buffer_frames(id) != Ok(o.info.buffer_frames)
                || !device::device_ids().is_ok_and(|ids| ids.contains(&id));
            if !changed {
                return;
            }
            self.close();
        }
        let res = self.try_open();
        if let Ok(mut s) = self.shared.lock() {
            match &res {
                Ok(()) => s.last_error = None,
                Err(e) => s.last_error = Some(e.to_string()),
            }
            s.device = self.open.as_ref().map(|o| o.info.clone());
        }
        if let Some(f) = self.first.take() {
            let _ = f.send(res);
        }
    }

    fn try_open(&mut self) -> Result<(), CaError> {
        let not_found = || CaError {
            what: format!("output device '{}' not found", self.cfg.device),
            status: 0,
        };
        let mut info = device::find_output_device(&self.cfg.device)?.ok_or_else(not_found)?;
        let max_ch = *self.cfg.device_channels.iter().max().unwrap_or(&1);
        if u32::from(max_ch) > info.output_channels {
            return Err(CaError {
                what: format!(
                    "'{}' has {} output channels, route needs channel {max_ch}",
                    info.name, info.output_channels
                ),
                status: 0,
            });
        }
        if !device::outputs_are_f32(info.id)? {
            return Err(CaError {
                what: format!("'{}' output format is not 32-bit float", info.name),
                status: 0,
            });
        }
        if let Some(b) = self.cfg.buffer_frames {
            if b != info.buffer_frames {
                device::set_buffer_frames(info.id, b)?;
                info.buffer_frames = device::buffer_frames(info.id)?;
            }
        }
        // Map device channels onto (buffer, offset) via the output stream layout.
        let layout = device::stream_layout(info.id, kAudioObjectPropertyScopeOutput)?;
        let mut map = Vec::with_capacity(self.cfg.device_channels.len());
        for &dc in &self.cfg.device_channels {
            let mut idx = usize::from(dc) - 1;
            let mut found = None;
            for (b, &n) in layout.iter().enumerate() {
                if idx < n as usize {
                    found = Some((b, idx, n as usize));
                    break;
                }
                idx -= n as usize;
            }
            map.push(found.ok_or_else(|| CaError {
                what: format!("channel {dc} not in output stream layout"),
                status: 0,
            })?);
        }

        // Initialise the host-clock timebase off the IO thread (`io_now_ns` reads it).
        let _ = device::host_time_ns();
        let mut consumer = self.consumer.take().expect("consumer present while closed");
        consumer.configure(info.sample_rate, info.buffer_frames.max(1) as usize);
        // Output side of the end-to-end latency: device latency + safety offset + one buffer.
        let out_frames = device::output_latency_frames(info.id) + info.buffer_frames;
        consumer.stats().set_output_latency(Duration::from_secs_f64(
            out_frames as f64 / info.sample_rate.max(1.0),
        ));
        consumer.start();
        let ctx = Box::into_raw(Box::new(IoCtx {
            consumer,
            map,
            expected_buffers: layout.len(),
        }));
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: `ctx` stays valid until the IO proc is destroyed in `close`.
        let st = unsafe {
            AudioDeviceCreateIOProcID(info.id, io_proc, ctx as *mut c_void, &mut proc_id)
        };
        if let Err(e) = check(st, || format!("create IO proc on '{}'", info.name)) {
            // SAFETY: the HAL never saw `ctx`.
            let mut ctx = unsafe { Box::from_raw(ctx) };
            ctx.consumer.stop();
            self.consumer = Some(ctx.consumer);
            return Err(e);
        }
        let l = Box::into_raw(Box::new(self.tx.clone()));
        for sel in WATCHED {
            let a = addr(sel, kAudioObjectPropertyScopeGlobal);
            // SAFETY: removed in `close` before `l` is freed.
            unsafe { AudioObjectAddPropertyListener(info.id, &a, listener, l as *mut c_void) };
        }
        self.open = Some(Open {
            info: info.clone(),
            proc_id,
            ctx,
            listener: l,
        });
        // SAFETY: valid device and proc id.
        let st = unsafe { AudioDeviceStart(info.id, proc_id) };
        if let Err(e) = check(st, || format!("start '{}'", info.name)) {
            self.close();
            return Err(e);
        }
        // SAFETY: ctx valid; stats are atomics.
        unsafe { (*ctx).consumer.stats().note_reconnect() };
        Ok(())
    }

    fn close(&mut self) {
        let Some(o) = self.open.take() else { return };
        // SAFETY: AudioDeviceStop from a non-IO thread returns after the IO proc has finished;
        // after DestroyIOProcID the HAL holds no reference to `ctx`.
        unsafe {
            AudioDeviceStop(o.info.id, o.proc_id);
            AudioDeviceDestroyIOProcID(o.info.id, o.proc_id);
            for sel in WATCHED {
                let a = addr(sel, kAudioObjectPropertyScopeGlobal);
                AudioObjectRemovePropertyListener(
                    o.info.id,
                    &a,
                    listener,
                    o.listener as *mut c_void,
                );
            }
            drop(Box::from_raw(o.listener));
            let mut ctx = Box::from_raw(o.ctx);
            ctx.consumer.stop();
            self.consumer = Some(ctx.consumer);
        }
        if let Ok(mut s) = self.shared.lock() {
            s.device = None;
        }
    }
}

/// The IO cycle's host time in ns, on the same clock as [`crate::host_time_ns`] (the
/// producers' burst stamps), or 0 if the HAL gave none. RT-safe (the timebase is cached).
///
/// X066: this used a `(u32, u32)` reduction of ns per 1e9 ticks, which overflowed for the
/// Apple-silicon timebase 125/3 (20833333333 / 500000000): `now` came out 5.7x too small, the
/// bridge saw every producer stamp far in its future and mis-timed its whole loop.
///
/// # Safety
/// `now` is null or points to a valid `AudioTimeStamp`.
unsafe fn io_now_ns(now: *const AudioTimeStamp) -> u64 {
    // SAFETY: caller contract.
    match unsafe { now.as_ref() } {
        Some(t) if t.mFlags & kAudioTimeStampHostTimeValid != 0 => {
            device::host_ticks_to_ns(t.mHostTime)
        }
        _ => 0,
    }
}

/// The HAL IO proc. RT thread: no allocation, locks or syscalls.
unsafe extern "C" fn io_proc(
    _dev: AudioObjectID,
    now: *const AudioTimeStamp,
    _in: *const AudioBufferList,
    _in_time: *const AudioTimeStamp,
    out: *mut AudioBufferList,
    _out_time: *const AudioTimeStamp,
    client: *mut c_void,
) -> OSStatus {
    if out.is_null() || client.is_null() {
        return 0;
    }
    // SAFETY: `client` is the IoCtx registered with this proc; only this thread touches it
    // while the device runs. `out` is a valid AudioBufferList with mNumberBuffers entries.
    unsafe {
        let ctx = &mut *(client as *mut IoCtx);
        let nbuf = (*out).mNumberBuffers as usize;
        let bufs = std::slice::from_raw_parts_mut((*out).mBuffers.as_mut_ptr(), nbuf);
        let mut frames = usize::MAX;
        for b in bufs.iter_mut() {
            if !b.mData.is_null() {
                std::ptr::write_bytes(b.mData as *mut u8, 0, b.mDataByteSize as usize);
                let ch = b.mNumberChannels.max(1) as usize;
                frames = frames.min(b.mDataByteSize as usize / (4 * ch));
            }
        }
        if frames == usize::MAX || frames == 0 || nbuf < ctx.expected_buffers {
            return 0;
        }
        let now_ns = io_now_ns(now);
        let map = &ctx.map;
        ctx.consumer.render(frames, now_ns, |i, samples| {
            for (s, &(b, off, stride)) in samples.iter().zip(map.iter()) {
                let buf = &bufs[b];
                if !buf.mData.is_null() {
                    *(buf.mData as *mut f32).add(i * stride + off) = *s;
                }
            }
        });
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{bridge, BridgeConfig, BridgeState};

    /// X066 regression: the IO proc's host time is on the producers' clock (it was 5.7x too
    /// small on Apple silicon, where the timebase is 125/3).
    #[test]
    fn io_now_is_on_the_producer_clock() {
        // SAFETY: trivial FFI.
        let ticks = unsafe { mach_absolute_time() };
        let mut ts: AudioTimeStamp = unsafe { std::mem::zeroed() };
        ts.mHostTime = ticks;
        ts.mFlags = kAudioTimeStampHostTimeValid;
        let now = crate::host_time_ns();
        // SAFETY: valid timestamp / null.
        let (io, none) = unsafe { (io_now_ns(&ts), io_now_ns(std::ptr::null())) };
        assert_eq!(none, 0);
        assert!(io <= now && now - io < 50_000_000, "io {io} vs host {now}");
        assert_eq!(io, device::host_ticks_to_ns(ticks));
    }

    /// Live device check (X022): opens the device named by `X32_HOSTIO_LIVE_DEVICE` (a name,
    /// UID or `default`) and runs the full bridge on **silence** for 1.5 s. Skipped without the
    /// variable, so `make check-full` (`--include-ignored`) never opens a device on its own.
    /// `X32_HOSTIO_LIVE_DEVICE="Scarlett 2i4 USB" cargo test -p x32-hostio --lib live_ -- --ignored --nocapture`
    #[test]
    #[ignore = "live: set X32_HOSTIO_LIVE_DEVICE=<device|default>; plays silence only"]
    fn live_device_runs_bridge_on_silence() {
        let Ok(dev) = std::env::var("X32_HOSTIO_LIVE_DEVICE") else {
            eprintln!("skipped: X32_HOSTIO_LIVE_DEVICE not set");
            return;
        };
        const FS: f64 = 48_000.0;
        const BLOCK: usize = 64;
        let (mut producer, consumer) = bridge(BridgeConfig {
            channels: 2,
            source_rate: FS,
            max_block_frames: BLOCK,
            ..BridgeConfig::default()
        });
        let out = HostOutput::start(
            HostOutputConfig {
                device: dev.clone(),
                device_channels: vec![1, 2],
                buffer_frames: None,
            },
            consumer,
            Duration::from_secs(2),
        )
        .expect("device opens");
        let info = out.device().expect("device open");
        let silence = [0.0f32; BLOCK];
        let start = std::time::Instant::now();
        let mut next = start;
        while start.elapsed() < Duration::from_millis(1500) {
            next += Duration::from_secs_f64(BLOCK as f64 / FS);
            if let Some(d) = next.checked_duration_since(std::time::Instant::now()) {
                std::thread::sleep(d);
            }
            producer.push_with(BLOCK, crate::host_time_ns(), |_| &silence);
        }
        let s = out.stats().snapshot();
        eprintln!("{dev:?} -> {:?}: {s:?}", info.name);
        assert_eq!(s.state, BridgeState::Running, "{s:?}");
        assert!(s.callbacks > 10);
        drop(out);
    }
}
