//! Host output bridges for the daemon (X022): which config is in use, starting the device
//! side of each bridge, and hot reconfiguration of a running audio session.
//!
//! Structure follows wing-sim `audio/hostio.rs` @ 957b406, except that a config change does not
//! restart the audio session: [`HostIo::set`] builds the new bridges and device outputs on the
//! control thread and publishes them to the RT thread through the [`x32_hostio::router`](mod@x32_hostio::router)
//! mailbox; the old outputs keep running until the RT thread has switched, then they are
//! dropped here (never on the RT thread).
//!
//! The device side is CoreAudio ([`x32_hostio::coreaudio::HostOutput`], macOS) unless a
//! [`DeviceFactory`] replaces it (tests: never open a real device).

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use x32_engine::topology::Topology;
use x32_hostio::{
    bridge, router, BridgeConfig, BridgeConsumer, BridgeStats, Feed, FeedSet, HostIoConfig,
    HostRouter, RouterControl, StatsSnapshot,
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
    /// `Stopped`, `Priming`, `Running`, ...
    pub state: String,
    pub fill_ms: f64,
    pub target_ms: f64,
    /// Bridge latency engine -> device output (`None` while not running).
    pub latency_ms: Option<f64>,
    pub correction_ppm: f64,
    pub drift_ppm: f64,
    pub underruns: u64,
    pub resyncs: u64,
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
            latency_ms: s.latency_ms(fs),
            correction_ppm: s.correction_ppm,
            drift_ppm: s.drift_ppm,
            underruns: s.underruns,
            resyncs: s.resyncs,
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
}

impl HostIo {
    /// A manager for `setting`; `factory` replaces CoreAudio (tests).
    pub fn new(setting: HostIoSetting, factory: Option<DeviceFactory>) -> Self {
        Self {
            setting,
            factory,
            attached: None,
            reference: None,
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
        let (set, outputs, errors) = self.build(&shape);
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
    /// the RT thread without restarting it (hot reconfiguration). Returns a summary (with
    /// device errors appended).
    pub fn set(&mut self, setting: HostIoSetting) -> String {
        self.setting = setting;
        let mut summary = self.summary();
        let Some(shape) = self.attached.as_ref().map(|a| a.shape.clone()) else {
            return summary;
        };
        let (set, outputs, errors) = self.build(&shape);
        let a = self.attached.as_mut().expect("attached");
        let gen = a.ctl.publish(set);
        let old = std::mem::replace(&mut a.outputs, outputs);
        a.retiring.push((gen, old));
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
                format!(
                    "{:?} {} fill {:.1}/{:.1}ms latency {lat} corr {:+.1}ppm (drift {:+.1}) \
                     underruns {} resyncs {}{}",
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

    /// Bridges + device outputs for the current setting (control thread).
    fn build(&self, shape: &SessionShape) -> (FeedSet, Vec<Output>, Vec<String>) {
        let Some(cfg) = self.setting.config() else {
            return (FeedSet::default(), Vec::new(), Vec::new());
        };
        let plans = match cfg.devices() {
            Ok(p) => p,
            Err(e) => return (FeedSet::default(), Vec::new(), vec![e.to_string()]),
        };
        let mut feeds = Vec::new();
        let mut outputs = Vec::new();
        let mut errors = Vec::new();
        for p in plans {
            let (producer, consumer) = bridge(BridgeConfig {
                channels: p.channels.len(),
                source_rate: shape.rate as f64,
                max_block_frames: shape.burst,
                target_latency: p.latency,
                ..BridgeConfig::default()
            });
            let taps: Vec<_> = p.channels.iter().map(|c| c.0).collect();
            let channels: Vec<u16> = p.channels.iter().map(|c| c.1).collect();
            let mut out = Output {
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
                cfg.buffer_frames,
                consumer,
            ) {
                Ok(h) => out.handle = Some(h),
                Err(e) => {
                    errors.push(format!("host output {:?}: {e}", p.device));
                    out.error = Some(e);
                }
            }
            feeds.push(Feed::for_taps(producer, &shape.topo, &taps));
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
