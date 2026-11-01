//! Host output bridges for the daemon (X022): which config is in use, starting the device
//! side of each bridge, and hot reconfiguration of a running audio session.
//!
//! Structure follows wing-sim `audio/hostio.rs` @ 957b406, except that a config change does not
//! restart the audio session: [`HostIo::set`] builds the new bridges and device outputs on the
//! control thread and publishes them to the RT thread through the [`x32_hostio::router`](mod@x32_hostio::router)
//! mailbox; the old outputs keep running until the RT thread has switched, then they are
//! dropped here (never on the RT thread). A device whose plan (taps, channels, latency) and
//! buffer request are unchanged keeps its bridge and device IO running across the switch
//! (X066, [`x32_hostio::Feed::inherit`]): no re-open, no re-priming, no gap.
//!
//! The device side is CoreAudio ([`x32_hostio::coreaudio::HostOutput`], macOS) unless a
//! [`DeviceFactory`] replaces it (tests: never open a real device).

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use x32_engine::topology::Topology;
use x32_hostio::{
    bridge, router, BridgeConfig, BridgeConsumer, BridgeStats, DevicePlan, Feed, FeedSet,
    HostIoConfig, HostRouter, RouterControl, StatsSnapshot,
};

/// Where the host-output config comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum HostIoSetting {
    /// No host outputs.
    Off,
    /// A parsed TOML file (`--hostio PATH`, `<state-dir>/hostio.toml`, `reload-hostio`).
    File(PathBuf, HostIoConfig),
    /// The built-in default when nothing is configured (X038): [`DEFAULT_ROUTE`].
    Builtin(HostIoConfig),
}

/// Route used when no host-output config exists (X038): the control-room monitor (solo bus /
/// monitor source) on the system default output, i.e. the engineer's headphones / speakers.
pub const DEFAULT_ROUTE: &str = r#"cr -> "default" 1/2"#;

impl HostIoSetting {
    /// Load a TOML config file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        HostIoConfig::from_toml_str(&text)
            .map(|c| HostIoSetting::File(path.to_path_buf(), c))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// [`HostIoSetting::Builtin`] with [`DEFAULT_ROUTE`].
    pub fn builtin() -> Self {
        let route = x32_hostio::Route::parse(DEFAULT_ROUTE).expect("default route parses");
        HostIoSetting::Builtin(HostIoConfig {
            routes: vec![route],
            ..HostIoConfig::default()
        })
    }

    /// The config, if any.
    pub fn config(&self) -> Option<&HostIoConfig> {
        match self {
            HostIoSetting::Off => None,
            HostIoSetting::File(_, c) | HostIoSetting::Builtin(c) => Some(c),
        }
    }

    /// The config file, if any.
    pub fn path(&self) -> Option<&Path> {
        match self {
            HostIoSetting::Off | HostIoSetting::Builtin(_) => None,
            HostIoSetting::File(p, _) => Some(p),
        }
    }
}

/// Human-readable summary of a host-output setting.
pub fn describe(s: &HostIoSetting) -> String {
    match s.config() {
        None => "host outputs off".into(),
        Some(c) if c.routes.is_empty() => "host outputs: no routes".into(),
        Some(c) => {
            let r: Vec<String> = c.routes.iter().map(|r| r.to_string()).collect();
            format!("host outputs: {}", r.join("; "))
        }
    }
}

/// Machine-readable state of one host bridge (`status.json`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct BridgeReport {
    /// Device as configured (name, UID or `default`).
    pub device: String,
    /// 1-based device channels fed.
    pub channels: Vec<u16>,
    /// Tap lane per device channel (`card/31`, `cr.L`, ...).
    pub taps: Vec<String>,
    /// `Stopped` (no device), `Priming` (silence until the ring holds the target; see
    /// `receiving`), `Running`.
    pub state: String,
    /// Estimated ring fill (low-passed while running), ms of engine audio.
    pub fill_ms: f64,
    pub target_ms: f64,
    /// Raw ring content at the last device callback (the burst sawtooth `fill_ms` smooths).
    pub ring_ms: f64,
    /// Bridge latency engine -> device output (`None` while not running).
    pub latency_ms: Option<f64>,
    pub correction_ppm: f64,
    pub drift_ppm: f64,
    pub underruns: u64,
    pub resyncs: u64,
    /// The engine is delivering (X066): `Priming` without it waits for the DAW / driver IO.
    pub receiving: bool,
    /// Device sample rate and IO buffer (frames); 0 while no device is open.
    pub device_rate: f64,
    pub device_buffer: u32,
    /// Producer burst (driver IO buffer, frames) the target is based on.
    pub burst_frames: u32,
    /// Device callbacks served (advancing = the device IO runs).
    pub callbacks: u64,
    /// Device (re)opens.
    pub reconnects: u64,
    /// Callbacks whose host time disagreed with the engine's (X066; should stay 0).
    pub clock_skews: u64,
    /// Device open error, if the device is missing (retried in the background).
    pub error: Option<String>,
}

/// Replaces the CoreAudio device side of a bridge: called with the device, its 1-based
/// channels and the consumer; the returned handle stops the device when dropped.
#[derive(Clone)]
pub struct DeviceFactory(pub Arc<DeviceStartFn>);

/// See [`DeviceFactory`].
pub type DeviceStartFn = dyn Fn(&str, &[u16], BridgeConsumer) -> Box<dyn Any + Send> + Send + Sync;

impl std::fmt::Debug for DeviceFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceFactory")
    }
}

/// One running device output.
struct Output {
    /// Bridge id (its feed's [`Feed::id`]).
    id: u64,
    /// What it was built from: an identical plan keeps it running (X066).
    plan: DevicePlan,
    buffer_frames: Option<u32>,
    device: String,
    channels: Vec<u16>,
    taps: Vec<String>,
    stats: Arc<BridgeStats>,
    handle: Option<Box<dyn Any + Send>>,
    error: Option<String>,
}

impl Output {
    fn report(&self, rate: u32) -> BridgeReport {
        let s: StatsSnapshot = self.stats.snapshot();
        let fs = rate as f64;
        #[cfg(target_os = "macos")]
        let live_err = self
            .handle
            .as_ref()
            .and_then(|h| h.downcast_ref::<x32_hostio::coreaudio::HostOutput>())
            .and_then(|h| h.last_error());
        #[cfg(not(target_os = "macos"))]
        let live_err: Option<String> = None;
        BridgeReport {
            device: self.device.clone(),
            channels: self.channels.clone(),
            taps: self.taps.clone(),
            state: format!("{:?}", s.state),
            fill_ms: s.fill_ms(fs),
            target_ms: s.target_frames / fs * 1e3,
            ring_ms: s.ring_frames / fs * 1e3,
            latency_ms: s.latency_ms(fs),
            correction_ppm: s.correction_ppm,
            drift_ppm: s.drift_ppm,
            underruns: s.underruns,
            resyncs: s.resyncs,
            receiving: s.receiving,
            device_rate: s.device_rate,
            device_buffer: s.device_buffer,
            burst_frames: s.burst_frames,
            callbacks: s.callbacks,
            reconnects: s.reconnects,
            clock_skews: s.clock_skews,
            error: live_err.or_else(|| self.error.clone()),
        }
    }
}

/// Session parameters the bridges are built for.
#[derive(Debug, Clone)]
struct SessionShape {
    rate: u32,
    burst: usize,
    topo: Topology,
}

struct Attached {
    shape: SessionShape,
    ctl: RouterControl,
    outputs: Vec<Output>,
    /// Outputs replaced by a publish, dropped once the RT side adopted that generation.
    retiring: Vec<(u64, Vec<Output>)>,
}

/// Control-side host-output manager (lives on the daemon's main thread).
pub struct HostIo {
    setting: HostIoSetting,
    factory: Option<DeviceFactory>,
    attached: Option<Attached>,
    /// Reference track A/B (X056): each session's router gets a player of this deck.
    reference: Option<Arc<x32_hostio::ReferenceDeck>>,
    /// Last bridge id handed out.
    last_id: u64,
}

impl HostIo {
    /// A manager for `setting`; `factory` replaces CoreAudio (tests).
    pub fn new(setting: HostIoSetting, factory: Option<DeviceFactory>) -> Self {
        Self {
            setting,
            factory,
            attached: None,
            reference: None,
            last_id: 0,
        }
    }

    /// Play this reference deck on the cr / phones lanes of every session attached from now on
    /// (X056).
    pub fn set_reference(&mut self, deck: Option<Arc<x32_hostio::ReferenceDeck>>) {
        self.reference = deck;
    }

    /// Current setting.
    pub fn setting(&self) -> &HostIoSetting {
        &self.setting
    }

    /// Summary of the current setting.
    pub fn summary(&self) -> String {
        describe(&self.setting)
    }

    /// Bridges for a new audio session at `rate` with engine blocks of `block` frames and
    /// producer bursts of about `burst` frames, against the console topology `topo`. Returns the
    /// RT half (move it to the engine thread) and device errors. Allocates (control thread).
    pub fn attach(
        &mut self,
        rate: u32,
        block: usize,
        burst: usize,
        topo: &Topology,
    ) -> (HostRouter, Vec<String>) {
        self.detach();
        let shape = SessionShape {
            rate,
            burst: burst.max(block),
            topo: topo.clone(),
        };
        let (set, outputs, errors) = self.build(&shape, &mut Vec::new());
        let (ctl, mut rt) = router(set, block.max(1024));
        if let Some(d) = &self.reference {
            rt.set_reference(Some(d.player(topo, rate, block.max(1024))));
        }
        self.attached = Some(Attached {
            shape,
            ctl,
            outputs,
            retiring: Vec::new(),
        });
        (rt, errors)
    }

    /// The audio session ended (its [`HostRouter`] is gone): stop every device output.
    pub fn detach(&mut self) {
        self.attached = None;
    }

    /// Whether an audio session is attached.
    #[cfg(test)]
    pub fn is_attached(&self) -> bool {
        self.attached.is_some()
    }

    /// Switch to `setting`. With a running session the new bridges are started and handed to
    /// the RT thread without restarting it (hot reconfiguration); devices whose routes are
    /// unchanged keep running untouched (X066). Returns a summary (with the kept devices and
    /// device errors appended).
    pub fn set(&mut self, setting: HostIoSetting) -> String {
        self.setting = setting;
        let mut summary = self.summary();
        let Some(shape) = self.attached.as_ref().map(|a| a.shape.clone()) else {
            return summary;
        };
        let mut old = std::mem::take(&mut self.attached.as_mut().expect("attached").outputs);
        let (set, outputs, errors) = self.build(&shape, &mut old);
        let kept: Vec<String> = outputs
            .iter()
            .filter(|o| {
                set.feeds()
                    .iter()
                    .any(|f| f.id() == o.id && f.producer().is_none())
            })
            .map(|o| format!("{:?}", o.device))
            .collect();
        let a = self.attached.as_mut().expect("attached");
        let gen = a.ctl.publish(set);
        a.outputs = outputs;
        a.retiring.push((gen, old));
        if !kept.is_empty() {
            summary = format!("{summary} (kept running: {})", kept.join(", "));
        }
        if !errors.is_empty() {
            summary = format!("{summary} ({})", errors.join("; "));
        }
        summary
    }

    /// Housekeeping (control thread, ~every 50 ms): free retired feed sets and stop the device
    /// outputs the RT thread no longer feeds.
    pub fn tick(&mut self) {
        if let Some(a) = &mut self.attached {
            a.ctl.collect();
            let ctl = &a.ctl;
            a.retiring.retain(|(gen, _)| !ctl.is_applied(*gen));
        }
    }

    /// Generation the RT thread feeds (`None` while detached).
    #[cfg(test)]
    pub fn applied_generation(&self) -> Option<u64> {
        self.attached.as_ref().map(|a| a.ctl.applied())
    }

    /// Per-bridge status of the current outputs.
    pub fn reports(&self) -> Vec<BridgeReport> {
        match &self.attached {
            None => Vec::new(),
            Some(a) => a.outputs.iter().map(|o| o.report(a.shape.rate)).collect(),
        }
    }

    /// One status line for the log.
    pub fn status_line(&self) -> String {
        let r = self.reports();
        if r.is_empty() {
            return "bridges: none".into();
        }
        let v: Vec<String> = r
            .iter()
            .map(|b| {
                let lat = b
                    .latency_ms
                    .map_or_else(|| "-".into(), |l| format!("{l:.1}ms"));
                let waiting = if b.state == "Priming" && !b.receiving {
                    " (no input)"
                } else {
                    ""
                };
                let skews = if b.clock_skews > 0 {
                    format!(" clock-skews {}", b.clock_skews)
                } else {
                    String::new()
                };
                format!(
                    "{:?} {}{waiting} fill {:.1}/{:.1}ms latency {lat} corr {:+.1}ppm (drift {:+.1}) \
                     underruns {} resyncs {}{skews}{}",
                    b.device,
                    b.state,
                    b.fill_ms,
                    b.target_ms,
                    b.correction_ppm,
                    b.drift_ppm,
                    b.underruns,
                    b.resyncs,
                    b.error
                        .as_deref()
                        .map(|e| format!(" error: {e}"))
                        .unwrap_or_default()
                )
            })
            .collect();
        format!("bridges: {}", v.join("; "))
    }

    /// Bridges + device outputs for the current setting (control thread). An output in
    /// `reuse` built from the same plan whose device started keeps running: it moves to the
    /// result and its feed inherits the running bridge (X066); what stays in `reuse` is
    /// replaced.
    fn build(
        &mut self,
        shape: &SessionShape,
        reuse: &mut Vec<Output>,
    ) -> (FeedSet, Vec<Output>, Vec<String>) {
        let Some(cfg) = self.setting.config() else {
            return (FeedSet::default(), Vec::new(), Vec::new());
        };
        let plans = match cfg.devices() {
            Ok(p) => p,
            Err(e) => return (FeedSet::default(), Vec::new(), vec![e.to_string()]),
        };
        let buffer_frames = cfg.buffer_frames;
        let mut feeds = Vec::new();
        let mut outputs = Vec::new();
        let mut errors = Vec::new();
        for p in plans {
            let taps: Vec<_> = p.channels.iter().map(|c| c.0).collect();
            if let Some(i) = reuse
                .iter()
                .position(|o| o.plan == p && o.buffer_frames == buffer_frames && o.handle.is_some())
            {
                let out = reuse.remove(i);
                feeds.push(Feed::inherit_for_taps(out.id, &shape.topo, &taps));
                outputs.push(out);
                continue;
            }
            let (producer, consumer) = bridge(BridgeConfig {
                channels: p.channels.len(),
                source_rate: shape.rate as f64,
                max_block_frames: shape.burst,
                target_latency: p.latency,
                ..BridgeConfig::default()
            });
            let channels: Vec<u16> = p.channels.iter().map(|c| c.1).collect();
            self.last_id += 1;
            let mut out = Output {
                id: self.last_id,
                plan: p.clone(),
                buffer_frames,
                device: p.device.clone(),
                channels: channels.clone(),
                taps: taps.iter().map(|t| t.to_string()).collect(),
                stats: producer.stats().clone(),
                handle: None,
                error: None,
            };
            match start_device(
                self.factory.as_ref(),
                &p.device,
                &channels,
                buffer_frames,
                consumer,
            ) {
                Ok(h) => out.handle = Some(h),
                Err(e) => {
                    errors.push(format!("host output {:?}: {e}", p.device));
                    out.error = Some(e);
                }
            }
            feeds.push(Feed::for_taps(producer, &shape.topo, &taps).with_id(out.id));
            outputs.push(out);
        }
        (FeedSet::new(feeds), outputs, errors)
    }
}

fn start_device(
    factory: Option<&DeviceFactory>,
    device: &str,
    channels: &[u16],
    buffer_frames: Option<u32>,
    consumer: BridgeConsumer,
) -> Result<Box<dyn Any + Send>, String> {
    if let Some(f) = factory {
        return Ok((f.0)(device, channels, consumer));
    }
    #[cfg(target_os = "macos")]
    {
        use x32_hostio::coreaudio::{HostOutput, HostOutputConfig};
        HostOutput::start(
            HostOutputConfig {
                device: device.to_string(),
                device_channels: channels.to_vec(),
                buffer_frames,
            },
            consumer,
            std::time::Duration::ZERO,
        )
        .map(|h| Box::new(h) as Box<dyn Any + Send>)
        .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (device, channels, buffer_frames, consumer);
        Err("CoreAudio unavailable on this platform".into())
    }
}

/// A simulated host output device (X067; the daemon's hidden `--hostio-sim SPEC`, used by the
/// soak test, docs/soak.md): every bridge's device side is a thread that renders its consumer
/// on the host clock like a CoreAudio IO proc, `buffer` frames per callback at `rate` Hz with
/// the device clock off by `ppm` (+ = faster), and discards the audio. Never opens a device,
/// so nothing plays on speakers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimDevice {
    /// Device clock error (ppm, + = the device consumes faster than nominal).
    pub ppm: f64,
    /// Frames per callback.
    pub buffer: u32,
    /// Nominal device rate (Hz).
    pub rate: f64,
    /// Time-constraint policy for the callback thread (as the HAL's IO thread has).
    pub rt: bool,
}

impl Default for SimDevice {
    fn default() -> Self {
        Self {
            ppm: 0.0,
            buffer: 256,
            rate: 48_000.0,
            rt: true,
        }
    }
}

impl SimDevice {
    /// Parse `ppm=P,buffer=N,rate=HZ` (any subset, comma separated; `on` / empty = defaults).
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut d = Self::default();
        for kv in spec
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "on")
        {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| format!("--hostio-sim: {kv:?} is not key=value"))?;
            let bad = || format!("--hostio-sim: bad value {v:?} for {k}");
            match k {
                "ppm" => d.ppm = v.parse().map_err(|_| bad())?,
                "buffer" => d.buffer = v.parse().map_err(|_| bad())?,
                "rate" => d.rate = v.parse().map_err(|_| bad())?,
                _ => return Err(format!("--hostio-sim: unknown key {k} (ppm, buffer, rate)")),
            }
        }
        if !(16..=4096).contains(&d.buffer)
            || !(8_000.0..=384_000.0).contains(&d.rate)
            || d.ppm.abs() > 1000.0
        {
            return Err("--hostio-sim: buffer 16..4096, rate 8000..384000, |ppm| <= 1000".into());
        }
        Ok(d)
    }

    /// One line for the log.
    pub fn describe(&self) -> String {
        format!(
            "host outputs: simulated devices ({} frames at {} Hz, clock {:+} ppm; nothing is played)",
            self.buffer, self.rate, self.ppm
        )
    }

    /// The device factory: one simulated device per bridge.
    pub fn factory(self) -> DeviceFactory {
        DeviceFactory(Arc::new(
            move |_dev: &str, _ch: &[u16], c: BridgeConsumer| {
                Box::new(SimOutput::start(self, c)) as Box<dyn Any + Send>
            },
        ))
    }
}

/// A running [`SimDevice`] (stops when dropped).
struct SimOutput {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SimOutput {
    fn start(d: SimDevice, mut c: BridgeConsumer) -> Self {
        use std::sync::atomic::Ordering::Relaxed;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::Builder::new()
            .name("x32-hostio-sim".into())
            .spawn(move || {
                let buffer = d.buffer as usize;
                // the device's clock: `rate * (1 + ppm)` frames per host second
                let period_ns = buffer as f64 * 1e9 / (d.rate * (1.0 + d.ppm * 1e-6));
                c.configure(d.rate, buffer);
                // a USB interface's: one buffer plus a small safety offset
                c.stats()
                    .set_output_latency(std::time::Duration::from_secs_f64(
                        (buffer + 32) as f64 / d.rate,
                    ));
                c.start();
                if d.rt {
                    let _ = x32_engine::rt::set_current_thread_time_constraint(
                        x32_engine::rt::TimeConstraint::for_period(period_ns as u64),
                    );
                }
                let mut t0 = x32_hostio::host_time_ns();
                let mut k = 0u64;
                while !st.load(Relaxed) {
                    k += 1;
                    let due = t0 + (k as f64 * period_ns) as u64;
                    let now = x32_hostio::host_time_ns();
                    if due > now {
                        std::thread::sleep(std::time::Duration::from_nanos(due - now));
                    }
                    // the IO proc's time stamp is the cycle's own time; the thread runs late
                    c.render(buffer, due, |_, _| {});
                    // far behind (machine suspended): continue from now, as the HAL would
                    if x32_hostio::host_time_ns() > due + 8 * period_ns as u64 {
                        t0 = x32_hostio::host_time_ns();
                        k = 0;
                    }
                }
                c.stop();
            })
            .expect("spawn simulated device thread");
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for SimOutput {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Host output devices as JSON for front ends (`devices` command): `[{"name", "uid",
/// "output_channels", "sample_rate", "default"}]`. Empty off macOS.
pub fn devices_json() -> Result<String, String> {
    #[derive(serde::Serialize)]
    struct Dev {
        name: String,
        uid: String,
        output_channels: u32,
        sample_rate: f64,
        default: bool,
    }
    #[cfg(target_os = "macos")]
    let list: Vec<Dev> = {
        use x32_hostio::coreaudio;
        let def = coreaudio::default_output_device()
            .map_err(|e| e.to_string())?
            .map(|d| d.id);
        coreaudio::list_output_devices()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|d| Dev {
                default: Some(d.id) == def,
                name: d.name,
                uid: d.uid,
                output_channels: d.output_channels,
                sample_rate: d.sample_rate,
            })
            .collect()
    };
    #[cfg(not(target_os = "macos"))]
    let list: Vec<Dev> = Vec::new();
    serde_json::to_string(&list).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use x32_engine::{Console, ConsoleConfig, EngineConfig};
    use x32_hostio::Route;

    fn topo() -> Topology {
        Console::placeholder(ConsoleConfig {
            engine: EngineConfig {
                workers: 0,
                rt_workers: false,
                ..EngineConfig::default()
            },
            ..ConsoleConfig::default()
        })
        .unwrap()
        .topology()
        .clone()
    }

    type Opened = Arc<Mutex<Vec<(String, Vec<u16>)>>>;

    /// A factory recording what was opened; handles count live outputs.
    fn fake() -> (DeviceFactory, Opened, Arc<()>) {
        let opened: Opened = Arc::default();
        let live = Arc::new(());
        let (o, l) = (opened.clone(), live.clone());
        let f = DeviceFactory(Arc::new(move |dev: &str, ch: &[u16], c: BridgeConsumer| {
            o.lock().unwrap().push((dev.to_string(), ch.to_vec()));
            Box::new((c, l.clone())) as Box<dyn Any + Send>
        }));
        (f, opened, live)
    }

    fn setting(lines: &[&str]) -> HostIoSetting {
        HostIoSetting::File(
            "/x/hostio.toml".into(),
            HostIoConfig {
                routes: lines.iter().map(|l| Route::parse(l).unwrap()).collect(),
                ..HostIoConfig::default()
            },
        )
    }

    #[test]
    fn hot_reconfig_swaps_outputs_after_rt_adopts() {
        let (f, opened, live) = fake();
        let mut h = HostIo::new(
            setting(&[r#"card/31-32 -> "Scarlett" 1/2"#, r#"cr -> "default" 1/2"#]),
            Some(f),
        );
        assert!(h.reports().is_empty());
        let (mut rt, errs) = h.attach(48_000, 64, 512, &topo());
        assert!(errs.is_empty());
        assert_eq!(rt.current().feeds().len(), 2);
        // count: `live` + the factory's copy + one per open output
        assert_eq!(Arc::strong_count(&live), 4);
        assert_eq!(opened.lock().unwrap()[0], ("Scarlett".into(), vec![1, 2]));
        let r = h.reports();
        assert_eq!(r[0].taps, vec!["card/31", "card/32"]);
        assert_eq!(r[1].taps, vec!["cr.L", "cr.R"]);
        assert_eq!(r[0].state, "Stopped");

        // reconfigure: one device, three channels
        let s = h.set(setting(&[r#"local/1-3 -> "Other" 1-3"#]));
        assert!(s.contains("local/1+local/2+local/3"), "{s}");
        assert_eq!(
            Arc::strong_count(&live),
            5,
            "old outputs run until the RT side switched"
        );
        h.tick();
        assert_eq!(Arc::strong_count(&live), 5);
        assert!(rt.poll());
        assert_eq!(rt.current().feeds().len(), 1);
        h.tick();
        assert_eq!(
            Arc::strong_count(&live),
            3,
            "old outputs dropped on the control thread"
        );
        assert_eq!(h.reports()[0].channels, vec![1, 2, 3]);

        // off: no feeds
        h.set(HostIoSetting::Off);
        assert!(rt.poll());
        assert!(rt.is_empty());
        h.tick();
        assert_eq!(Arc::strong_count(&live), 2);
        assert_eq!(h.summary(), "host outputs off");
        h.detach();
        drop(rt);
    }

    /// X066: `reload-hostio` with a device's routes unchanged keeps that device open and its
    /// bridge fed (the RT side moves the producer over); a changed device is replaced.
    #[test]
    fn reload_keeps_unchanged_devices_running() {
        let (f, opened, live) = fake();
        let two = [r#"card/31-32 -> "Scarlett" 1/2"#, r#"cr -> "default" 1/2"#];
        let mut h = HostIo::new(setting(&two), Some(f));
        let (mut rt, _) = h.attach(48_000, 64, 512, &topo());
        let stats = |rt: &HostRouter| -> Vec<Arc<BridgeStats>> {
            rt.current()
                .feeds()
                .iter()
                .map(|f| f.producer().expect("fed").stats().clone())
                .collect()
        };
        let before = stats(&rt);
        assert_eq!(opened.lock().unwrap().len(), 2);
        // same file again: nothing reopens, both bridges move over
        let s = h.set(setting(&two));
        assert!(s.contains(r#"kept running: "Scarlett", "default""#), "{s}");
        assert!(rt.poll());
        h.tick();
        assert_eq!(opened.lock().unwrap().len(), 2, "no device reopened");
        assert_eq!(Arc::strong_count(&live), 4, "both outputs still open");
        let after = stats(&rt);
        assert!(before.iter().zip(&after).all(|(a, b)| Arc::ptr_eq(a, b)));
        // "default" gets other taps: replaced; Scarlett kept
        let s = h.set(setting(&[two[0], r#"aux/1-2 -> "default" 1/2"#]));
        assert!(s.contains(r#"kept running: "Scarlett")"#), "{s}");
        assert!(rt.poll());
        h.tick();
        assert_eq!(opened.lock().unwrap().len(), 3);
        assert_eq!(opened.lock().unwrap()[2].0, "default");
        assert_eq!(Arc::strong_count(&live), 4, "old default output closed");
        let now = stats(&rt);
        assert!(Arc::ptr_eq(&now[0], &before[0]));
        assert!(!Arc::ptr_eq(&now[1], &before[1]));
        assert_eq!(h.reports()[1].taps, vec!["aux/1", "aux/2"]);
        // a latency change replaces it too
        let mut c = setting(&[two[0]]);
        if let HostIoSetting::File(_, cfg) = &mut c {
            cfg.latency = std::time::Duration::from_millis(9);
        }
        h.set(c);
        assert!(rt.poll());
        h.tick();
        assert_eq!(opened.lock().unwrap().len(), 4, "Scarlett reopened");
        drop(rt);
    }

    /// X067: the simulated device (`--hostio-sim`) plays a bridge at its own clock: Running,
    /// no underruns, the drift estimate follows its clock error.
    #[test]
    fn simulated_device_runs_a_bridge() {
        assert_eq!(SimDevice::parse("").unwrap(), SimDevice::default());
        let d = SimDevice::parse("ppm=-60, buffer=128,rate=48000").unwrap();
        assert_eq!((d.ppm, d.buffer, d.rate), (-60.0, 128, 48_000.0));
        assert!(SimDevice::parse("ppm").is_err());
        assert!(SimDevice::parse("buffer=8").is_err());
        assert!(SimDevice::parse("speed=2").is_err());
        let mut h = HostIo::new(
            setting(&[r#"card/31-32 -> "sim" 1/2"#]),
            Some(SimDevice { rt: false, ..d }.factory()),
        );
        let (mut rt, errs) = h.attach(48_000, 64, 64, &topo());
        assert!(errs.is_empty());
        // the engine side: 64-frame bursts on the host clock, until the device played a while
        // (a loaded machine may need longer: wait on the condition, 30 s at most)
        let t0 = std::time::Instant::now();
        let zero = vec![0.0f32; 4096];
        let mut n = 0u64;
        let done = |h: &HostIo| {
            let r = &h.reports()[0];
            r.state == "Running" && r.callbacks > 500
        };
        while !(n.is_multiple_of(64) && done(&h)) {
            assert!(
                t0.elapsed() < std::time::Duration::from_secs(30),
                "{:?}",
                h.reports()
            );
            let due = t0 + std::time::Duration::from_nanos(n * 1_333_333);
            if let Some(w) = due.checked_duration_since(std::time::Instant::now()) {
                std::thread::sleep(w);
            }
            rt.poll();
            rt.push_block(64, |_| &zero[..64]);
            rt.end_burst(x32_hostio::host_time_ns(), 64);
            n += 1;
        }
        let r = &h.reports()[0];
        assert_eq!(r.state, "Running", "{r:?}");
        assert_eq!((r.device_buffer, r.device_rate), (128, 48_000.0));
        assert!(r.callbacks > 500, "{r:?}");
        assert_eq!(r.clock_skews, 0);
        h.detach();
        drop(rt);
    }

    #[test]
    fn set_while_detached_only_changes_setting() {
        let (f, opened, _live) = fake();
        let mut h = HostIo::new(HostIoSetting::Off, Some(f));
        let s = h.set(setting(&[r#"aux/1-2 -> "A" 1/2"#]));
        assert!(s.starts_with("host outputs: aux/1+aux/2"), "{s}");
        assert!(opened.lock().unwrap().is_empty());
        let (rt, _) = h.attach(44_100, 64, 64, &topo());
        assert_eq!(rt.current().feeds().len(), 1);
        assert_eq!(opened.lock().unwrap().len(), 1);
        assert!(h.status_line().contains("\"A\" Stopped"));
    }

    #[test]
    fn loads_files_and_reports_errors() {
        let dir = std::env::temp_dir().join(format!("x32hio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("h.toml");
        std::fs::write(&p, x32_hostio::EXAMPLE_TOML).unwrap();
        let s = HostIoSetting::load(&p).unwrap();
        assert_eq!(s.path(), Some(p.as_path()));
        assert!(describe(&s).contains("card/31+card/32 -> \"default\" 1/2"));
        std::fs::write(&p, "[[route]]\nmap = 'bus/1 -> \"A\" 1/2'\n").unwrap();
        assert!(HostIoSetting::load(&p).unwrap_err().contains("unknown tap"));
        assert!(HostIoSetting::load(&dir.join("missing.toml")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let json = devices_json().unwrap();
        assert!(json.starts_with('['));
    }
}
