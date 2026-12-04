import Foundation
import Testing
@testable import X32SimCore

/// Repo root (this file is apps/X32SimMenu/Tests/X32SimCoreTests/...).
let repoRoot = URL(filePath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()

func fixture(_ path: String) throws -> Data {
    try Data(contentsOf: repoRoot.appending(path: "fixtures/\(path)"))
}

func tempDir(_ tag: String) throws -> URL {
    // short path: sockaddr_un holds 104 bytes
    let d = URL(filePath: "/tmp/x32sm-\(getpid())-\(tag)", directoryHint: .isDirectory)
    try? FileManager.default.removeItem(at: d)
    try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
    return d
}

@Suite struct UninstallTests {
    /// A fake install: home with ~/.local/bin tools, an app bundle and a driver bundle.
    func install(_ tag: String) throws -> (home: URL, app: URL, driver: URL) {
        let root = try tempDir(tag)
        let fm = FileManager.default
        let bin = root.appending(path: "home/.local/bin")
        try fm.createDirectory(at: bin, withIntermediateDirectories: true)
        for t in ["x32-sim", "x32-diff", "unrelated"] {
            fm.createFile(atPath: bin.appending(path: t).path(percentEncoded: false), contents: nil)
        }
        let app = root.appending(path: "Applications/X32SimMenu.app")
        let driver = root.appending(path: "HAL/X32Simulator.driver")
        try fm.createDirectory(at: app, withIntermediateDirectories: true)
        try fm.createDirectory(at: driver, withIntermediateDirectories: true)
        return (root.appending(path: "home"), app, driver)
    }

    @Test func `an installed copy removes the driver, its tools and the app`() throws {
        let i = try install("uninst")
        let plan = Uninstaller.plan(bundleURL: i.app, repoRoot: "", home: i.home, driverURL: i.driver)
        #expect(plan.driver == i.driver && plan.app == i.app)
        #expect(plan.tools.map(\.lastPathComponent) == ["x32-sim", "x32-diff"])
        #expect(plan.summary.count == 3)

        var trashed: [URL] = []
        try Uninstaller.removeUserFiles(plan) { trashed.append($0) }
        #expect(trashed == [i.app])
        let left = try FileManager.default.contentsOfDirectory(
            atPath: i.home.appending(path: ".local/bin").path(percentEncoded: false))
        #expect(left == ["unrelated"])
    }

    @Test func `a development build only offers the driver`() throws {
        let i = try install("uninst-dev")
        let plan = Uninstaller.plan(bundleURL: i.app, repoRoot: "/repo", home: i.home, driverURL: i.driver)
        #expect(plan == UninstallPlan(driver: i.driver))
        try FileManager.default.removeItem(at: i.driver)
        #expect(Uninstaller.plan(bundleURL: i.app, repoRoot: "/repo", home: i.home, driverURL: i.driver).isEmpty)
    }

    @Test func `the privileged command removes only the driver bundle and restarts coreaudiod`() {
        let cmd = Uninstaller.privilegedCommand(driver: Uninstaller.driverURL)
        #expect(cmd.hasPrefix("/bin/rm -rf '/Library/Audio/Plug-Ins/HAL/X32Simulator.driver' && "))
        #expect(cmd.contains("launchctl kickstart -k system/com.apple.audio.coreaudiod"))
        #expect(Uninstaller.privilegedCommand(driver: URL(filePath: "/a'b")).contains("'/a'\\''b'"))
        let script = Uninstaller.appleScript(command: "echo \"x\\y\"")
        #expect(script.hasPrefix("do shell script \"echo \\\"x\\\\y\\\"\" with prompt "))
        #expect(script.hasSuffix("with administrator privileges"))
    }
}

@Suite struct StatusTests {
    /// `fixtures/control/status.json` is also checked against the Rust serializer
    /// (`control::tests::status_matches_shared_fixture`).
    @Test func `decodes the daemon's status document`() throws {
        let s = try DaemonStatus.decode(fixture("control/status.json"))
        #expect(s.pid == 4242 && s.version == "0.1.0")
        #expect(s.sceneFile == "/Users/x/Scenes/Rivers.scn")
        let a = try #require(s.audio)
        #expect(a.mode == "driver" && a.attached && a.rate == 48_000)
        #expect(a.loadPct == 7.5 && a.peakLoadPct == 12.0 && a.xruns == 2)
        let b = try #require(a.bridges.first)
        #expect(b.device == "Scarlett 2i4 USB" && b.channels == [1, 2] && b.taps == ["card/31", "card/32"])
        #expect(b.latencyMs == 23.25 && b.error == nil)
        #expect(b.receiving == true && b.ringMs == 18.5 && b.callbacks == 22_050 && b.clockSkews == 0)
        #expect(b.summary == "Running, latency 23.2 ms, fill 21.0/21.0 ms, drift -0.5 ppm")
        #expect(b.deviceText == "48 kHz / 128, engine bursts 512")
        let o = try #require(s.osc)
        #expect(o.addr == "0.0.0.0:10023" && o.xremoteClients == 1)
        #expect(s.editClients == 1)
        #expect(s.virtualSoundcheck)
        #expect(s.routing?.switch == "REC" && s.routing?.cardStrips == 32)
        let show = try #require(s.show)
        #expect(show.summary == "Rivers: scene 003 \"Verse\"")
        let midi = try #require(s.midi)
        #expect(midi.available && midi.error == nil && midi.remote == "MC" && midi.sent == 34)
        let surface = try #require(midi.surface)
        #expect(surface.layer == "BUS 9-16" && surface.faders.count == 8 && surface.muteLeds[1])
        #expect(surface.names.last == "Vocals")
        let ab = try #require(s.ab)
        #expect(ab.activeSide == .b && ab.safes && ab.ready)
        #expect(ab.a?.label == "rivers-reaper.scn" && ab.a?.source == "file")
        #expect(ab.b?.label == "\"Mix B\" (captured)" && ab.b?.path == nil)
        let rec = try #require(s.record)
        #expect(rec.isRecording && !rec.isPaused && rec.format == "s24" && rec.sampleRate == 48_000)
        #expect(rec.taps == ["mainlr", "bus/01-02"] && rec.files.count == 2)
        #expect(rec.folder?.lastPathComponent == "20261101-120000")
        #expect(rec.summary == "REC 0:12 mainlr bus/01-02")
        #expect(rec.usb.isRecording && rec.usb.state == "REC" && rec.usb.seconds == 3.0)
        #expect(rec.usb.file?.hasSuffix("/recordings/usb/R_20261101-120500.wav") == true)
        let l = try #require(s.loudness)
        #expect(l.source == "main" && l.attached && l.rate == 48_000 && l.seconds == 182.4)
        #expect(l.integrated == -14.6 && l.shortTerm == -14.05 && l.momentaryMax == -9.87)
        #expect(l.truePeakMax == -0.42 && l.plr == 14.18 && l.correlation == 0.82 && l.lra == 6.3)
        #expect(l.truePeakOver)
        #expect(l.summary == "I -14.6  S -14.1  TP -0.4  Corr +0.82")
        let r = l.reference
        #expect(r.ready && r.on && r.engaged && r.matched && r.fileRate == 44_100)
        #expect(r.matchDb == -5.4 && r.positionS == 63.2 && r.trimDb == 0)
        #expect(r.label == "reference-master.wav  -9.2 LUFS  match -5.4 dB")
    }

    /// X066: the menu tells "waiting for the DAW" from "filling" and flags trouble; bridge
    /// reports from older daemons (no X066 fields, here the user's stale live snapshot) still
    /// decode and summarise.
    @Test func `bridge summaries`() throws {
        let old = """
        {"device":"default","channels":[1,2],"taps":["cr.L","cr.R"],"state":"Priming",
         "fill_ms":-16.16,"target_ms":26.33,"latency_ms":null,"correction_ppm":-67.7,
         "drift_ppm":-125.3,"underruns":13,"resyncs":0,"error":null}
        """
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        var b = try d.decode(BridgeReport.self, from: Data(old.utf8))
        #expect(b.receiving == nil && b.deviceText == nil)
        #expect(b.summary == "Priming, fill 0.0/26.3 ms, 13 underruns")
        b.receiving = false
        b.underruns = 0
        #expect(b.summary == "Waiting for audio")
        b.receiving = true
        b.fillMs = 12.5
        b.clockSkews = 4
        #expect(b.summary == "Priming, fill 12.5/26.3 ms, clock mismatch")
        b.state = "Stopped"
        b.error = "output device 'X' not found"
        #expect(b.summary == "Stopped: output device 'X' not found")
        b.deviceRate = 44_100
        b.deviceBuffer = 1024
        b.burstFrames = 0
        #expect(b.deviceText == "44.1 kHz / 1024")
    }

    @Test func `older and minimal documents still decode`() throws {
        // no osc/routing/show/scene_file, no audio.xruns (pre-X054 daemon), audio off
        let json = """
        {"running":true,"pid":7,"version":"0.1.0","updated_unix":1.0,"uptime_s":1.0,
         "state_dir":"/s","hostio_path":null,"hostio":"host outputs off","audio":
         {"mode":"dummy","attached":true,"rate":48000,"block":64,"frames":0,"load_pct":1.0,
          "peak_load_pct":2.0,"avg_cycle_us":1.0,"max_cycle_us":2.0,"bridges":[],"message":""},
         "virtual_soundcheck":false}
        """
        let s = try DaemonStatus.decode(Data(json.utf8))
        #expect(s.osc == nil && s.show == nil && s.sceneFile == nil && s.editClients == 0)
        #expect(s.audio?.xruns == nil && s.midi == nil && s.ab == nil && s.record == nil)
        #expect(s.audio?.xruns == nil && s.midi == nil && s.ab == nil && s.loudness == nil)
    }

    @Test(arguments: [
        ("CUES", 12, "Intro", "Show: cue 012 \"Intro\""),
        ("SNIPPETS", 0, "", "Show: snippet 000"),
        ("SCENES", -1, "", "Show: no position"),
    ])
    func `show summary`(mode: String, position: Int, item: String, expected: String) {
        #expect(ShowReport(name: "Show", mode: mode, position: position, item: item).summary == expected)
    }

    @Test func `liveness needs running, a fresh document and the process`() throws {
        var s = try DaemonStatus.decode(fixture("control/status.json"))
        let now = Date(timeIntervalSince1970: s.updatedUnix + 1)
        #expect(s.isLive(now: now, processExists: { _ in true }))
        #expect(!s.isLive(now: now, processExists: { _ in false }))
        #expect(!s.isLive(now: now.addingTimeInterval(10), processExists: { _ in true }))
        s.running = false
        #expect(!s.isLive(now: now, processExists: { _ in true }))
        #expect(DaemonStatus.processExists(getpid()))
        #expect(!DaemonStatus.processExists(0))
    }

    @Test func `status reader tolerates missing and partial files`() throws {
        let dir = try tempDir("status")
        defer { try? FileManager.default.removeItem(at: dir) }
        let r = StatusReader(stateDir: dir)
        #expect(r.read() == nil)
        try Data("{\"running\": tr".utf8).write(to: r.url)
        #expect(r.read() == nil)
        try fixture("control/status.json").write(to: r.url)
        #expect(r.read()?.pid == 4242)
    }
}

@Suite struct HostIOTests {
    @Test(arguments: [
        ("card/31-32", 2, "card/31/32"),
        ("card 31/32", 2, "card/31/32"),
        ("usb_out/1-3,5", 4, "card/1-3,5"),
        ("local/16", 1, "local/16"),
        ("aux", 6, "aux/1-6"),
        ("AES50-B/48", 1, "aes50b/48"),
        ("ultranet/1,2", 2, "p16/1/2"),
        ("cr", 2, "cr"),
        ("mon.l", 1, "cr.L"),
        ("phones/R", 1, "phones.R"),
        ("phones/L/R", 2, "phones"),
        ("cr/2", 1, "cr.R"),
    ])
    func `parses tap references like parse_tap`(text: String, lanes: Int, canonical: String) throws {
        let t = try TapRef.parse(text)
        #expect(t.lanes == lanes)
        #expect(t.text == canonical)
        #expect(try TapRef.parse(t.text) == t)
    }

    @Test(arguments: ["card/33", "aux/7", "cr.X", "foo/1", "", "card/31+local/1", "card/2-1", "local/0"])
    func `rejects bad taps`(text: String) {
        #expect(throws: HostIOError.self) { try TapRef.parse(text) }
    }

    /// X063: `+`-joined routes (as x32-sim's `status` prints them) load as editable routes.
    @Test func `joined taps split into editable routes`() throws {
        #expect(try TapRef.parseJoined("card/31+card/32") == [TapRef(kind: .card, channels: [31, 32])])
        #expect(try TapRef.parseJoined("cr.L+cr.R") == [TapRef(kind: .cr)])
        #expect(try TapRef.parseJoined("cr+card/1").count == 2)
        let rs = try HostRoute.parseAll(#"cr+card/1+card/2 -> "Dev" 1/2/5/6"#)
        #expect(rs.map(\.mapLine) == [#"cr -> "Dev" 1/2"#, #"card/1/2 -> "Dev" 5/6"#])
        #expect(throws: HostIOError.self) { try HostRoute.parseAll(#"cr+card/1 -> "Dev" 1/2"#) }
        #expect(throws: HostIOError.self) { try HostRoute.parse(#"cr+card/1 -> "Dev" 1/2/3"#) }
        let cfg = try HostIOConfig.parse(toml: """
        [[hostio.route]]
        map = 'card/31+card/32 -> "default" 1/2'
        [[hostio.route]]
        source = "p16/1+aux/2"
        device = "X"
        channels = "3/4"
        latency_ms = 7
        """)
        #expect(cfg.routes.map(\.mapLine) == [#"card/31/32 -> "default" 1/2"#, #"p16/1 -> "X" 3"#,
                                              #"aux/2 -> "X" 4"#])
        #expect(cfg.routes.map(\.latencyMs) == [nil, 7, 7])
        #expect(try HostIOConfig.parse(toml: cfg.toml()) == cfg)
    }

    @Test func `channel lists`() throws {
        #expect(try ChannelList.parse("1/2") == [1, 2])
        #expect(try ChannelList.parse("1-4, 7") == [1, 2, 3, 4, 7])
        #expect(throws: HostIOError.self) { try ChannelList.parse("0") }
        #expect(throws: HostIOError.self) { try ChannelList.parse("1//2") }
        #expect(ChannelList.format([3, 4]) == "3/4")
        #expect(ChannelList.format([1, 2, 3, 5]) == "1-3,5")
        #expect(ChannelList.format([7]) == "7")
    }

    @Test func `routes parse quoted and unquoted devices`() throws {
        let r = try HostRoute.parse(#"card/31-32 -> "Scarlett 2i4 USB" 1/2"#)
        #expect(r.device == "Scarlett 2i4 USB" && r.deviceChannels == [1, 2])
        #expect(r.mapLine == #"card/31/32 -> "Scarlett 2i4 USB" 1/2"#)
        let u = try HostRoute.parse("local/1 -> BuiltInSpeakerDevice 2")
        #expect(u.device == "BuiltInSpeakerDevice")
        #expect(throws: HostIOError.self) { try HostRoute.parse(#"cr -> "Dev" 1"#) }
        #expect(throws: HostIOError.self) { try HostRoute.parse("cr Dev 1/2") }
    }

    /// The writer produces exactly the fixture the Rust parser test
    /// (`x32_hostio::config::tests::parses_x32simmenu_output`) accepts.
    @Test func `writes the TOML x32-sim accepts`() throws {
        let cfg = HostIOConfig(latencyMs: 5, bufferFrames: 256, routes: [
            HostRoute(source: TapRef(kind: .card, channels: [31, 32]), device: "My Interface",
                      deviceChannels: [1, 2]),
            HostRoute(source: TapRef(kind: .cr, side: .left), device: "MacBook Pro Speakers",
                      deviceChannels: [2], latencyMs: 8.5),
            HostRoute(source: TapRef(kind: .phones), device: "My Interface", deviceChannels: [3, 4]),
            HostRoute(source: TapRef(kind: .p16, channels: [1, 2, 3, 5]), device: "BlackHole 16ch",
                      deviceChannels: [1, 2, 3, 4]),
        ])
        try cfg.validate()
        let expected = String(decoding: try fixture("hostio/x32simmenu.toml"), as: UTF8.self)
        #expect(cfg.toml() == expected)
        #expect(try HostIOConfig.parse(toml: expected) == cfg)
    }

    @Test func `reads the repo's example and structured routes`() throws {
        let ex = try String(contentsOf: repoRoot.appending(path: "crates/x32-hostio/hostio.example.toml"),
                            encoding: .utf8)
        #expect(try HostIOConfig.parse(toml: ex) == .defaultConfig)
        let structured = """
        latency_ms = 3.0
        [[route]]   # top-level form
        source = "card/1-2"
        device = "My Interface"
        channels = "3/4"
        latency_ms = 8
        """
        let c = try HostIOConfig.parse(toml: structured)
        #expect(c.latencyMs == 3)
        #expect(c.routes.first?.source == TapRef(kind: .card, channels: [1, 2]))
        #expect(c.routes.first?.latencyMs == 8)
    }

    @Test(arguments: [
        "[hostio]\nbogus = 1",
        "[[hostio.route]]\nmap = 'cr -> \"A\" 1/2'\nsource = 'x'",
        "[[hostio.route]]\nmap = 'cr -> \"A\" 1/2'\n[[hostio.route]]\nmap = 'phones -> \"A\" 2/3'",
        "[hostio]\nlatency_ms = 2000",
        "[other]",
        "[[hostio.route]]\nmap = 'cr -> \"A\" 1/2",
    ])
    func `rejects bad configs`(toml: String) {
        #expect(throws: HostIOError.self) { try HostIOConfig.parse(toml: toml) }
    }

    @Test func `quotes device names with apostrophes`() throws {
        let cfg = HostIOConfig(routes: [
            HostRoute(source: TapRef(kind: .local, channels: [1, 2]), device: "Sam's Speakers",
                      deviceChannels: [1, 2]),
        ])
        #expect(try HostIOConfig.parse(toml: cfg.toml()) == cfg)
    }
}

@Suite struct DaemonTests {
    @Test func `daemon command line`() {
        let p = DaemonPaths(stateDir: URL(filePath: "/s/X32 Sim", directoryHint: .isDirectory))
        #expect(DaemonProcess.arguments(paths: p, hostioExists: false, scene: nil)
            == ["--state-dir", "/s/X32 Sim/"])
        #expect(DaemonProcess.arguments(paths: p, hostioExists: true, scene: URL(filePath: "/x/a b.scn"))
            == ["--state-dir", "/s/X32 Sim/", "--hostio", "/s/X32 Sim/hostio.toml", "--scene", "/x/a b.scn"])
    }

    @Test func `standard paths honour the environment`() {
        let p = DaemonPaths.standard(environment: ["X32SIM_STATE_DIR": "/tmp/xs"])
        #expect(p.socketURL.path(percentEncoded: false) == "/tmp/xs/control.sock")
        #expect(p.stateURL.path(percentEncoded: false) == "/tmp/xs/state.scn")
        let d = DaemonPaths.standard(environment: [:])
        #expect(d.stateDir.path(percentEncoded: false).hasSuffix("Library/Application Support/X32Simulator/"))
    }

    /// Same file and format as x32-sim's `control::read_soundcheck` / `write_soundcheck`.
    @Test func `soundcheck setting persists in the state dir`() throws {
        let dir = try tempDir("sc")
        defer { try? FileManager.default.removeItem(at: dir) }
        let p = DaemonPaths(stateDir: dir)
        #expect(p.savedSoundcheck() == nil)
        try p.saveSoundcheck(false)
        #expect(try String(contentsOf: dir.appending(path: "virtual-soundcheck"), encoding: .utf8) == "off\n")
        #expect(p.savedSoundcheck() == false)
        try Data("on\n".utf8).write(to: p.soundcheckURL)
        #expect(p.savedSoundcheck() == true)
        try Data("bogus".utf8).write(to: p.soundcheckURL)
        #expect(p.savedSoundcheck() == nil)
    }

    @Test func `binary locator takes the first executable`() throws {
        let a = try tempDir("bin-a"), b = try tempDir("bin-b")
        defer { [a, b].forEach { try? FileManager.default.removeItem(at: $0) } }
        let exe = b.appending(path: "x32-sim")
        try Data("#!/bin/sh\n".utf8).write(to: exe)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: exe.path(percentEncoded: false))
        try Data().write(to: a.appending(path: "x32-diff"))  // not executable
        let loc = BinaryLocator(searchDirs: [a, b])
        #expect(loc.find("x32-sim")?.path(percentEncoded: false) == exe.path(percentEncoded: false))
        #expect(loc.find("x32-diff") == nil)
        // PATH entries come after the bundle and repo directories
        let std = BinaryLocator.standard(bundle: .main, environment: ["PATH": b.path(percentEncoded: false),
                                                                      "X32SIM_BIN_DIR": a.path(percentEncoded: false)])
        #expect(std.searchDirs.first == a)
        #expect(std.find("x32-sim")?.path(percentEncoded: false) == exe.path(percentEncoded: false))
    }

    @Test func `locator reports a newer build in a later directory`() throws {
        let dir = try tempDir("stale")
        defer { try? FileManager.default.removeItem(at: dir) }
        let a = dir.appending(path: "a", directoryHint: .isDirectory)
        let b = dir.appending(path: "b", directoryHint: .isDirectory)
        for d in [a, b] { try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true) }
        let old = a.appending(path: "x32-sim"), new = b.appending(path: "x32-sim")
        for f in [old, new] {
            try Data("#!/bin/sh\n".utf8).write(to: f)
            try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: f.path(percentEncoded: false))
        }
        let now = Date()
        try FileManager.default.setAttributes([.modificationDate: now.addingTimeInterval(-3600)],
                                              ofItemAtPath: old.path(percentEncoded: false))
        let loc = BinaryLocator(searchDirs: [a, b])
        #expect(loc.newerBuild(of: "x32-sim")?.newer == new)
        try FileManager.default.setAttributes([.modificationDate: now.addingTimeInterval(-7200)],
                                              ofItemAtPath: new.path(percentEncoded: false))
        #expect(loc.newerBuild(of: "x32-sim") == nil)
    }

    @Test func `diff maps x32-diff exit codes`() async throws {
        let dir = try tempDir("diff")
        defer { try? FileManager.default.removeItem(at: dir) }
        let tool = dir.appending(path: "fake-diff")
        try Data("""
        #!/bin/sh
        case "$1" in
          /bad) echo nope >&2; exit 2 ;;
          /same) exit 0 ;;
        esac
        echo "diff $1 $2 $3 $4"; exit 1
        """.utf8).write(to: tool)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: tool.path(percentEncoded: false))
        let d = try await DaemonProcess.diff(x32Diff: tool, URL(filePath: "/a.scn"), URL(filePath: "/b.scn"),
                                             extra: ["--only", "eq"])
        #expect(d == SceneDiff(text: "diff /a.scn /b.scn --only eq\n", differs: true))
        let same = try await DaemonProcess.diff(x32Diff: tool, URL(filePath: "/same"), URL(filePath: "/b"))
        #expect(!same.differs)
        await #expect(throws: ProcessFailure("nope")) {
            try await DaemonProcess.diff(x32Diff: tool, URL(filePath: "/bad"), URL(filePath: "/b"))
        }
    }

    /// The real x32-diff (when built) on the repo's fixtures.
    @Test(.enabled(if: FileManager.default.isExecutableFile(
        atPath: repoRoot.appending(path: "target/release/x32-diff").path(percentEncoded: false))))
    func `real x32-diff on fixtures`() async throws {
        let tool = repoRoot.appending(path: "target/release/x32-diff")
        let rivers = repoRoot.appending(path: "fixtures/Rivers.scn")
        let same = try await DaemonProcess.diff(x32Diff: tool, rivers, rivers)
        #expect(!same.differs)
        let d = try await DaemonProcess.diff(x32Diff: tool, rivers,
                                             repoRoot.appending(path: "fixtures/unity-passthrough.scn"))
        #expect(d.differs && !d.text.isEmpty)
    }

    @Test func `decodes the daemon's devices reply`() throws {
        let json = """
        [{"name":"Scarlett 2i4 USB","uid":"AppleUSBAudioEngine:x","output_channels":4,"sample_rate":48000.0,"default":true},
         {"name":"X32 Simulator","uid":"x32sim","output_channels":32,"sample_rate":48000.0,"default":false},
         {"name":"BlackHole 16ch","uid":"bh","output_channels":16,"sample_rate":48000.0,"default":false}]
        """
        let d = try AudioDevices.decode(devicesReply: json)
        #expect(d.map(\.name) == ["BlackHole 16ch", "Scarlett 2i4 USB"])
        #expect(d.last?.outputChannels == 4)
        #expect(try AudioDevices.decode(devicesReply: "[]").isEmpty)
        #expect(throws: (any Error).self) { try AudioDevices.decode(devicesReply: "nope") }
    }

    @Test func `device listing does not crash`() {
        for d in AudioDevices.outputDevices() {
            #expect(d.outputChannels > 0)
            #expect(d.name != AudioDevices.simulatorDeviceName)
        }
    }
}

@Suite struct ControlClientTests {
    @Test func `reply parsing`() throws {
        #expect(try ControlClient.parseReply("ok virtual soundcheck on\n") == "virtual soundcheck on")
        #expect(try ControlClient.parseReply("ok\n") == "")
        #expect(throws: ControlError.daemon("no console")) { try ControlClient.parseReply("err no console\n") }
        #expect(throws: ControlError.badReply("(no reply)")) { try ControlClient.parseReply("") }
    }

    @Test func `talks to a line server`() async throws {
        let dir = try tempDir("sock")
        defer { try? FileManager.default.removeItem(at: dir) }
        let sock = dir.appending(path: "control.sock")
        let server = try FakeServer(path: sock.path(percentEncoded: false)) { line in
            switch line {
            case "ping": "ok x32-sim 0.1.0 pid 1"
            case "soundcheck off": "ok virtual soundcheck off, /config/routing REC"
            default: "err unknown command \"\(line)\""
            }
        }
        let client = ControlClient(socketURL: sock, timeout: 5)
        #expect(try await client.request("ping") == "x32-sim 0.1.0 pid 1")
        #expect(try await client.request("soundcheck off") == "virtual soundcheck off, /config/routing REC")
        await #expect(throws: ControlError.daemon("unknown command \"bogus\"")) {
            try await client.request("bogus")
        }
        server.stop()
        #expect(throws: ControlError.self) { try client.send("ping") }
    }

    @Test func `missing socket is an io error`() {
        let c = ControlClient(socketURL: URL(filePath: "/tmp/x32sm-none-\(getpid()).sock"))
        #expect {
            try c.send("ping")
        } throws: { e in
            if case .io = e as? ControlError { return true }
            return false
        }
    }
}

/// Minimal Unix-socket line server: one reply line per request line.
final class FakeServer: @unchecked Sendable {
    private let fd: Int32
    private let path: String
    private let thread: Thread

    init(path: String, reply: @escaping @Sendable (String) -> String) throws {
        self.path = path
        unlink(path)
        let lfd = socket(AF_UNIX, SOCK_STREAM, 0)
        fd = lfd
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            let b = Array(path.utf8)
            raw.copyBytes(from: b)
            raw[b.count] = 0
        }
        let rc = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(lfd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard rc == 0, listen(lfd, 4) == 0 else { throw ControlError.io("bind \(path)") }
        thread = Thread {
            while true {
                let c = accept(lfd, nil, nil)
                if c < 0 { return }
                var buf = [UInt8](repeating: 0, count: 1024)
                var acc: [UInt8] = []
                while true {
                    let n = buf.withUnsafeMutableBytes { read(c, $0.baseAddress, $0.count) }
                    if n <= 0 { break }
                    acc += buf[..<n]
                    while let nl = acc.firstIndex(of: UInt8(ascii: "\n")) {
                        let line = String(decoding: acc[..<nl], as: UTF8.self)
                        acc.removeSubrange(...nl)
                        let out = Array((reply(line) + "\n").utf8)
                        _ = out.withUnsafeBytes { write(c, $0.baseAddress, $0.count) }
                    }
                }
                close(c)
            }
        }
        thread.start()
    }

    func stop() {
        shutdown(fd, SHUT_RDWR)
        close(fd)
        unlink(path)
    }
}

@Suite struct ABTests {
    @Test func `control lines for the ab command`() {
        let f = URL(filePath: "/Users/x/My Mixes/riversxsam.scn")
        #expect(ABCommand.select(.a) == "ab a")
        #expect(ABCommand.toggle == "ab toggle" && ABCommand.off == "ab off")
        #expect(ABCommand.load(.b, f) == "ab load b /Users/x/My Mixes/riversxsam.scn")
        #expect(ABCommand.save(.a, f) == "ab save a /Users/x/My Mixes/riversxsam.scn")
        #expect(ABCommand.capture(.b) == "ab capture b")
        #expect(SceneCommand.load(f) == "scene-load /Users/x/My Mixes/riversxsam.scn")
        #expect(SceneCommand.isUnsupported(ControlError.daemon(#"unknown command "scene-load""#)))
        #expect(!SceneCommand.isUnsupported(ControlError.daemon("/x.scn: No such file")))
        #expect(ABCommand.capture(.a, name: " Gig ") == "ab capture a Gig")
        #expect(ABCommand.diff() == "ab diff")
        #expect(ABCommand.diff(only: "eq dyn, sends") == "ab diff eq,dyn,sends")
        #expect(ABCommand.safes(false) == "ab safes off")
        #expect(ABSide.a.other == .b && ABSide.b.label == "B")
    }

    @Test func `decodes the ab diff reply`() throws {
        let d = try ABCommand.decodeDiff(#"{"changes":2,"differs":true,"text":"Ch 01 Kick\n  fader: +1.9 dB"}"#)
        #expect(d == SceneDiff(text: "Ch 01 Kick\n  fader: +1.9 dB", differs: true))
        #expect(throws: (any Error).self) { try ABCommand.decodeDiff("not json") }
    }

    @Test func `suggested save names`() {
        #expect(ABCommand.suggestedFileName(ABSlot(name: "x", path: "/a/riversxsam.scn", source: "file"))
                == "riversxsam.scn")
        #expect(ABCommand.suggestedFileName(ABSlot(name: "Mix A/B", path: nil, source: "live")) == "Mix A-B.scn")
        #expect(ABCommand.suggestedFileName(nil) == "Mix.scn")
        let r = ABReport(active: "A", a: ABSlot(name: "R", path: nil, source: "live"))
        #expect(r.activeSide == .a && !r.ready && r.slot(.a)?.name == "R" && r.slot(.b) == nil)
    }
}

@Suite struct RecordingTests {
    @Test func `builds record commands from the taps selector`() {
        #expect(RecordCommand.start(selected: []) == nil)
        #expect(RecordCommand.start(selected: ["bus/01-02", "mainlr"]) == "record start mainlr bus/01-02 s24")
        let folder = URL(filePath: "/Users/x/My Takes", directoryHint: .isDirectory)
        #expect(RecordCommand.start(selected: ["rec"], custom: "ch/1-4, mainlr ch/1-4", format: .f32,
                                    folder: folder)
                == "record start rec ch/1-4 mainlr f32 /Users/x/My Takes/")
        #expect(RecordCommand.customTaps(" a,b  c ") == ["a", "b", "c"])
        #expect(RecordTapChoice.presets.first?.tap == "mainlr")
        #expect(RecordTapChoice.presets.contains { $0.tap == "bus/15-16" })
        #expect(RecordTapChoice.presets.contains { $0.tap == "rec" })
        #expect(Set(RecordTapChoice.presets.map(\.id)).count == RecordTapChoice.presets.count)
    }

    @Test func `clock and summary`() {
        #expect(RecordCommand.clock(0) == "0:00")
        #expect(RecordCommand.clock(725.9) == "12:05")
        #expect(RecordCommand.clock(3723) == "1:02:03")
        #expect(RecordReport().summary == "Off" && !RecordReport().isRecording)
        let r = RecordReport(state: "paused", taps: ["mc"], seconds: 61, droppedFrames: 64)
        #expect(r.summary == "PAUSED 1:01 mc (64 frames dropped)")
        #expect(!UsbRecordReport().isRecording)
    }

    @Test func `decodes an off recorder`() throws {
        let json = """
        {"state":"off","taps":[],"files":[],"format":"","sample_rate":0,"seconds":0.0,
         "dropped_frames":0,"overruns":0,"error":null,"last":"recorded 1.0 s","usb":
         {"state":"STOP","file":null,"seconds":0.0,"dropped_frames":0,"error":null,"last":null}}
        """
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        let r = try d.decode(RecordReport.self, from: Data(json.utf8))
        #expect(!r.isRecording && r.last == "recorded 1.0 s" && r.folder == nil)
    }
}

@Suite struct LoudnessTests {
    @Test func `control lines for loudness and reference`() {
        #expect(LoudnessCommand.status == "loudness" && LoudnessCommand.reset == "loudness reset")
        #expect(LoudnessCommand.source(" bus 1-2 ") == "loudness source bus 1-2")
        #expect(LoudnessCommand.menuSources.first == "main")
        #expect(LoudnessCommand.menuSources.contains("bus 15-16") && LoudnessCommand.menuSources.contains("mtx 5-6"))
        #expect(!LoudnessCommand.menuSources.contains("bus 16-17"))
        let f = URL(filePath: "/Users/x/My Music/ref.wav")
        #expect(ReferenceCommand.load(f) == "reference load /Users/x/My Music/ref.wav")
        #expect(ReferenceCommand.on(true) == "reference on" && ReferenceCommand.on(false) == "reference off")
        #expect(ReferenceCommand.match(false) == "reference match off")
        #expect(ReferenceCommand.trim(-2.5) == "reference trim -2.5")
        #expect(ReferenceCommand.toggle == "reference toggle" && ReferenceCommand.unload == "reference unload")
    }

    @Test func `readout formatting and reference labels`() {
        #expect(LoudnessFormat.level(nil) == "–" && LoudnessFormat.level(-23.04) == "-23.0")
        #expect(LoudnessFormat.correlation(-1) == "-1.00" && LoudnessFormat.correlation(nil) == "–")
        #expect(LoudnessFormat.gain(0) == "+0.0 dB" && LoudnessFormat.gain(nil) == "– dB")
        let quiet = LoudnessReport(source: "bus 3", integrated: -30, truePeakMax: -12)
        #expect(quiet.summary == "I -30.0  S –  TP -12.0" && !quiet.truePeakOver)
        #expect(ReferenceReport().label == "none" && !ReferenceReport().ready)
        #expect(ReferenceReport(state: "loading", name: "a.wav").label == "loading a.wav…")
        #expect(ReferenceReport(state: "error", error: "x: no audio").label == "error: x: no audio")
        let r = ReferenceReport(state: "ready", name: "a.wav", matched: false, trimDb: -3, integrated: -8)
        #expect(r.label == "a.wav  -8.0 LUFS  trim -3.0 dB")
    }

    @Test func `decodes a reference while loading`() throws {
        let json = """
        {"source":"mon","attached":false,"rate":0,"seconds":0.0,"momentary":null,"short_term":null,
         "integrated":null,"lra":null,"momentary_max":null,"short_term_max":null,"true_peak":null,
         "true_peak_max":null,"plr":null,"correlation":null,"lapped":3,
         "reference":{"state":"loading","path":"/a/b.wav","name":"b.wav","error":null,"on":false,
          "engaged":false,"matched":true,"trim_db":0.0,"match_db":null,"gain_db":0.0,
          "integrated":null,"lra":null,"true_peak_max":null,"seconds":0.0,"position_s":0.0,
          "file_rate":0}}
        """
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        let l = try d.decode(LoudnessReport.self, from: Data(json.utf8))
        #expect(l.source == "mon" && l.lapped == 3 && l.summary == "I –  S –  TP –")
        #expect(l.reference.state == "loading" && !l.reference.ready)
    }
}
