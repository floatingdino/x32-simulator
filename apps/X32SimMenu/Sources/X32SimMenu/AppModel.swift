import AppKit
import Foundation
import Observation
import UniformTypeIdentifiers
import X32SimCore

/// App state: daemon status (polled from `status.json`), daemon process, scene, soundcheck,
/// routing and compare actions. Main-actor isolated (module default); blocking socket/process
/// work runs in `@concurrent` helpers of X32SimCore. Forked from WingSimMenu (T064).
@Observable
final class AppModel {
    let paths: DaemonPaths
    let locator: BinaryLocator
    let client: ControlClient

    /// Latest status document while the daemon is live.
    private(set) var status: DaemonStatus?
    /// The daemon process this app started (if any, while it runs).
    private(set) var child: Process?
    private(set) var busy = false
    /// Last action result / error for the menu.
    private(set) var message: String?
    private(set) var isError = false
    /// Scene file to start the daemon from (chosen with Open while stopped).
    private(set) var pendingScene: URL?
    /// A fresher x32-sim build than the one the app would run (dev builds only).
    private(set) var newerBuild: (found: URL, newer: URL)?
    private(set) var useNewerBuild = false
    /// Virtual soundcheck setting for the next start (while stopped).
    private(set) var savedSoundcheck: Bool

    /// Routing being edited (the hostio TOML) and the devices to pick from.
    var routing: HostIOConfig
    private(set) var savedRouting: HostIOConfig
    private(set) var devices: [OutputDevice] = []

    /// Compare window: the two files, an optional `--only` section list and the last report.
    var diffA: URL?
    var diffB: URL?
    var diffOnly = ""
    private(set) var diffResult: SceneDiff?
    private(set) var diffError: String?

    private var poller: Task<Void, Never>?

    init(paths: DaemonPaths = .standard(), locator: BinaryLocator = .standard()) {
        self.paths = paths
        self.locator = locator
        client = ControlClient(socketURL: paths.socketURL)
        savedSoundcheck = paths.savedSoundcheck() ?? true
        let loaded = Self.loadRouting(paths)
        routing = loaded.config
        savedRouting = loaded.config
        if let e = loaded.error { report(e, error: true) }
        refresh()
        startPolling()
    }

    // MARK: status

    var isRunning: Bool { status != nil }
    var startedHere: Bool { child?.isRunning == true }
    var sceneFile: URL? {
        status?.sceneFile.map { URL(filePath: $0) } ?? pendingScene
    }
    var routingDirty: Bool { routing != savedRouting }
    /// Virtual soundcheck as running, else as the next start will have it.
    var soundcheck: Bool { status?.virtualSoundcheck ?? savedSoundcheck }

    func startPolling() {
        guard poller == nil else { return }
        poller = Task { [weak self] in
            while !Task.isCancelled {
                self?.refresh()
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    /// Re-read `status.json` (small file; cheap enough for the main actor once a second).
    func refresh() {
        let s = StatusReader(stateDir: paths.stateDir).read()
        status = (s?.isLive() == true) ? s : nil
        newerBuild = locator.newerBuild(of: "x32-sim")
        if let c = child, !c.isRunning {
            child = nil
            if status == nil, c.terminationStatus != 0 {
                let tail = DaemonProcess.logTail(paths: paths, maxLines: 3)
                report("x32-sim exited (\(c.terminationStatus)): \(tail)", error: true)
            }
        }
    }

    // MARK: daemon

    func start(scene: URL? = nil) {
        guard !isRunning else { return }
        let preferred = useNewerBuild ? newerBuild?.newer : nil
        guard let bin = preferred ?? locator.find("x32-sim") else {
            let dirs = locator.searchDirs.prefix(3).map { $0.path(percentEncoded: false) }.joined(separator: ", ")
            report("x32-sim not found (looked in \(dirs) and PATH). Run `make build` or `make app`.", error: true)
            return
        }
        do {
            let s = scene ?? pendingScene
            child = try DaemonProcess.launch(binary: bin, paths: paths, scene: s)
            report("Starting x32-sim (pid \(child?.processIdentifier ?? 0))\(s.map { " with \($0.lastPathComponent)" } ?? "")…")
            pendingScene = nil
        } catch {
            report("Starting x32-sim failed: \(error.localizedDescription)", error: true)
        }
    }

    func adoptNewerBuild() {
        useNewerBuild = true
        report("Using the newer x32-sim build\(isRunning ? "; stop and start x32-sim to switch" : "").")
    }

    func stop() {
        perform("Stopping x32-sim") { client in
            try await client.request("quit")
        } then: { [weak self] _ in
            self?.report("x32-sim stopped.")
            self?.terminateChildLater()
        } onError: { [weak self] in
            self?.child?.terminate()
        }
    }

    /// A child that ignores `quit` gets SIGTERM after 5 s.
    private func terminateChildLater() {
        guard let c = child else { return }
        Task {
            try? await Task.sleep(for: .seconds(5))
            if c.isRunning { c.terminate() }
        }
    }

    // MARK: scenes and show

    /// Open a `.scn`: while stopped it is used at the next start; while running it is recalled
    /// into the live console with the daemon's `scene-load` command (X063; routing follows at once,
    /// the result is autosaved). A daemon too old for `scene-load` is restarted with `--scene`.
    func openScene() {
        guard let url = Self.chooseScene(title: "Open Scene") else { return }
        guard isRunning else {
            pendingScene = url
            report("\(url.lastPathComponent) will be loaded when x32-sim starts.")
            return
        }
        busy = true
        report("Loading \(url.lastPathComponent)…")
        let client = client
        Task {
            do {
                report(try await client.request(SceneCommand.load(url)))
                busy = false
                refresh()
            } catch {
                busy = false
                if SceneCommand.isUnsupported(error) {
                    restart(scene: url)
                } else {
                    report("Loading \(url.lastPathComponent) failed: \(error)", error: true)
                }
            }
        }
    }

    /// Restart the daemon with `--scene` (fallback for daemons without `scene-load`).
    private func restart(scene url: URL) {
        let wasExternal = !startedHere
        let paths = paths
        perform("Restarting x32-sim with \(url.lastPathComponent)") { client in
            _ = try await client.request("quit")
            // wait for the old daemon to write its final status (running: false)
            for _ in 0..<100 {
                try? await Task.sleep(for: .milliseconds(100))
                if StatusReader(stateDir: paths.stateDir).read()?.isLive() != true { break }
            }
            return ""
        } then: { [weak self] _ in
            guard let self else { return }
            self.refresh()
            if self.isRunning {
                self.report("x32-sim did not stop; scene not loaded.", error: true)
                return
            }
            self.child = nil
            self.start(scene: url)
            if wasExternal {
                self.message? += " (the previous x32-sim was not started by this app; its flags were not kept)"
            }
        }
    }

    func revealSceneFile() {
        guard let f = sceneFile else { return }
        NSWorkspace.shared.activateFileViewerSelecting([f])
    }

    // MARK: virtual soundcheck

    /// Switch virtual soundcheck (live and persisted by the daemon), or the setting for the
    /// next start while stopped.
    func setSoundcheck(_ on: Bool) {
        guard isRunning else {
            do {
                try paths.saveSoundcheck(on)
                savedSoundcheck = on
                report("Virtual soundcheck \(on ? "on" : "off") from the next start.")
            } catch {
                report("Saving the soundcheck setting failed: \(error.localizedDescription)", error: true)
            }
            return
        }
        perform("Virtual soundcheck \(on ? "on" : "off")") { client in
            try await client.request("soundcheck \(on ? "on" : "off")")
        } then: { [weak self] reply in
            self?.savedSoundcheck = on
            self?.report(reply)
        }
    }

    // MARK: compare scenes

    /// Defaults: A = the daemon's start scene, B = the autosaved current state.
    func prepareDiff() {
        if diffA == nil { diffA = sceneFile }
        if diffB == nil, FileManager.default.fileExists(atPath: paths.stateURL.path(percentEncoded: false)) {
            diffB = paths.stateURL
        }
    }

    func chooseDiffFile(a: Bool) {
        guard let url = Self.chooseScene(title: a ? "Compare: File A" : "Compare: File B", any: true) else { return }
        if a { diffA = url } else { diffB = url }
    }

    func useCurrentState(a: Bool) {
        if a { diffA = paths.stateURL } else { diffB = paths.stateURL }
    }

    func runDiff() {
        guard let a = diffA, let b = diffB else { return }
        guard let tool = locator.find("x32-diff") else {
            diffError = "x32-diff not found. Run `make build` or `make app`."
            return
        }
        let only = diffOnly.split(whereSeparator: { $0 == " " || $0 == "," }).map(String.init)
        let extra = only.isEmpty ? [] : ["--only", only.joined(separator: ",")]
        diffError = nil
        busy = true
        Task {
            defer { busy = false }
            do {
                diffResult = try await DaemonProcess.diff(x32Diff: tool, a, b, extra: extra)
            } catch {
                diffResult = nil
                diffError = "\(error)"
            }
        }
    }

    func copyDiff() {
        guard let t = diffResult?.text else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(t, forType: .string)
    }

    // MARK: A/B compare (X052)

    /// The daemon's A/B state (nil while stopped or from an older daemon).
    var ab: ABReport? { status?.ab }

    func abSelect(_ side: ABSide) {
        abRequest("A/B: \(side.label)", ABCommand.select(side))
    }

    func abToggle() {
        abRequest("A/B toggle", ABCommand.toggle)
    }

    func abOff() {
        abRequest("A/B off", ABCommand.off)
    }

    func abSafes(_ on: Bool) {
        abRequest("A/B safes \(on ? "on" : "off")", ABCommand.safes(on))
    }

    /// Load a `.scn` into slot `side` (the live mix too when that slot is active).
    func abLoad(_ side: ABSide) {
        guard let url = Self.chooseScene(title: "Load into \(side.label)") else { return }
        abRequest("Loading \(url.lastPathComponent) into \(side.label)", ABCommand.load(side, url))
    }

    /// The live mix becomes slot `side`.
    func abCapture(_ side: ABSide) {
        abRequest("Capturing the live mix into \(side.label)", ABCommand.capture(side))
    }

    /// Save slot `side` as a console scene (`.scn` loads on the X32 and in X32-Edit).
    func abSave(_ side: ABSide) {
        NSApp.activate(ignoringOtherApps: true)
        let p = NSSavePanel()
        p.title = "Save \(side.label) as X32 Scene"
        p.allowedContentTypes = [UTType(filenameExtension: "scn")].compactMap { $0 }
        p.nameFieldStringValue = ABCommand.suggestedFileName(ab?.slot(side))
        if let dir = ab?.slot(side)?.path.map({ URL(filePath: $0).deletingLastPathComponent() }) {
            p.directoryURL = dir
        }
        guard p.runModal() == .OK, let url = p.url else { return }
        perform("Saving \(side.label)") { client in
            try await client.request(ABCommand.save(side, url))
        } then: { [weak self] path in
            self?.report("Saved \(side.label) to \(path)")
        }
    }

    /// Diff A -> B into the compare window's result.
    func abDiff() {
        let only = diffOnly
        diffError = nil
        perform("Comparing A and B") { client in
            try ABCommand.decodeDiff(try await client.request(ABCommand.diff(only: only)))
        } then: { [weak self] d in
            self?.diffResult = d
            self?.report(d.differs ? "A and B differ (see Compare Scenes)." : "A and B are the same.")
        }
    }

    private func abRequest(_ what: String, _ line: String) {
        perform(what) { client in
            try await client.request(line)
        }
    }

    // MARK: recording (X051)

    /// The daemon's recorder state (nil while stopped or from an older daemon).
    var record: RecordReport? { status?.record }
    /// Taps ticked in the selector (`RecordTapChoice.presets` ids).
    var recordTaps: Set<String> = ["mainlr"]
    /// Extra taps typed by the user (`ch/1-4 aux/1-2`).
    var recordCustom = ""
    var recordFormat: RecordFormat = .s24

    func recordStart() {
        guard let line = RecordCommand.start(selected: recordTaps, custom: recordCustom,
                                             format: recordFormat) else {
            report("Select at least one tap to record.", error: true)
            return
        }
        perform("Recording") { client in
            try await client.request(line)
        }
    }

    func recordStop() {
        perform("Stopping the recording") { client in
            try await client.request(RecordCommand.stop)
        }
    }

    func recordPause(_ on: Bool) {
        perform(on ? "Pausing" : "Resuming") { client in
            try await client.request(on ? RecordCommand.pause : RecordCommand.resume)
        }
    }

    /// Show the current recording's folder, else `<state-dir>/recordings`.
    func revealRecordings() {
        let dir = record?.folder ?? paths.stateDir.appending(path: "recordings", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        NSWorkspace.shared.activateFileViewerSelecting([dir])
    }

    // MARK: loudness + reference (X056)

    /// The daemon's loudness meter (nil while stopped or from an older daemon).
    var loudness: LoudnessReport? { status?.loudness }

    func loudnessReset() {
        abRequest("Loudness reset", LoudnessCommand.reset)
    }

    func loudnessSource(_ tap: String) {
        abRequest("Loudness source \(tap)", LoudnessCommand.source(tap))
    }

    /// Choose a WAV and load it as the reference track (decoded by the daemon).
    func referenceLoad() {
        NSApp.activate(ignoringOtherApps: true)
        let p = NSOpenPanel()
        p.title = "Load Reference Track (WAV)"
        p.allowedContentTypes = ["wav", "wave", "bwf"].compactMap { UTType(filenameExtension: $0) }
        p.allowsOtherFileTypes = true
        guard p.runModal() == .OK, let url = p.url else { return }
        abRequest("Loading \(url.lastPathComponent)", ReferenceCommand.load(url))
    }

    func referenceOn(_ on: Bool) {
        abRequest("Reference \(on ? "on" : "off")", ReferenceCommand.on(on))
    }

    func referenceMatch(_ on: Bool) {
        abRequest("Loudness match \(on ? "on" : "off")", ReferenceCommand.match(on))
    }

    func referenceUnload() {
        abRequest("Unloading the reference", ReferenceCommand.unload)
    }

    // MARK: routing

    /// Devices from the daemon's `devices` command while it runs, else from CoreAudio.
    func reloadDevices() {
        guard isRunning else {
            devices = AudioDevices.outputDevices()
            return
        }
        let client = client
        Task {
            do {
                devices = try AudioDevices.decode(devicesReply: try await client.request("devices"))
            } catch {
                devices = AudioDevices.outputDevices()
            }
        }
    }

    func revertRouting() {
        routing = savedRouting
    }

    /// Validate, write `<state-dir>/hostio.toml`, and reload the daemon's bridges if it runs.
    func applyRouting() {
        do {
            try routing.validate()
            try FileManager.default.createDirectory(at: paths.stateDir, withIntermediateDirectories: true)
            try routing.toml().write(to: paths.hostioURL, atomically: true, encoding: .utf8)
            savedRouting = routing
        } catch {
            report("Routing not saved: \(error)", error: true)
            return
        }
        guard isRunning else {
            report("Routing saved; applies when x32-sim starts.")
            return
        }
        let path = paths.hostioURL.path(percentEncoded: false)
        perform("Reloading host outputs") { client in
            try await client.request("reload-hostio \(path)")
        }
    }

    func hostOutputsOff() {
        perform("Host outputs off") { client in
            try await client.request("hostio-off")
        }
    }

    // MARK: uninstall

    /// Confirm, stop the daemon, remove the driver (administrator prompt), the installed tools
    /// and the app, then quit. Scenes and settings in the state folder are kept.
    func uninstall() {
        let plan = Uninstaller.plan(
            bundleURL: Bundle.main.bundleURL,
            repoRoot: Bundle.main.object(forInfoDictionaryKey: DaemonPaths.repoRootKey) as? String)
        guard !plan.isEmpty else {
            report("Nothing to uninstall: the audio driver is not installed and this is a development build.")
            return
        }
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Uninstall X32 Simulator?"
        alert.informativeText = "This removes:\n"
            + plan.summary.map { "• \($0)" }.joined(separator: "\n")
            + (plan.driver == nil ? "" : "\n\nQuit your DAW and other audio apps first.")
            + "\n\nScenes and settings in \(paths.stateDir.path(percentEncoded: false)) are kept."
        alert.addButton(withTitle: "Uninstall")
        alert.addButton(withTitle: "Cancel")
        guard alert.runModal() == .alertFirstButtonReturn else { return }

        busy = true
        report("Uninstalling…")
        let client = client
        Task {
            defer { busy = false }
            if isRunning {
                _ = try? await client.request("quit")
                for _ in 0..<50 where isRunning {
                    try? await Task.sleep(for: .milliseconds(100))
                    refresh()
                }
                child?.terminate()
            }
            do {
                if let driver = plan.driver {
                    try await Uninstaller.removeDriver(driver)
                }
                try Uninstaller.removeUserFiles(plan)
            } catch is UninstallCancelled {
                report("Uninstall cancelled; nothing was removed (x32-sim was stopped if it was running).")
                return
            } catch {
                report("Uninstall failed: \(error)", error: true)
                return
            }
            if plan.app != nil {
                NSApp.terminate(nil)
            } else {
                report("Audio driver removed.")
            }
        }
    }

    // MARK: misc

    func openLog() {
        NSWorkspace.shared.open(paths.logURL)
    }

    func revealStateDir() {
        NSWorkspace.shared.activateFileViewerSelecting([paths.stateDir])
    }

    private func report(_ text: String, error: Bool = false) {
        message = text
        isError = error
    }

    /// Run a control request off the main actor, then report its reply.
    private func perform<T: Sendable>(_ what: String,
                                      _ body: @escaping @Sendable (ControlClient) async throws -> T,
                                      then: ((T) -> Void)? = nil,
                                      onError: (() -> Void)? = nil) {
        busy = true
        report("\(what)…")
        let client = client
        Task {
            defer { busy = false }
            do {
                let r = try await body(client)
                if let then {
                    then(r)
                } else {
                    let s = (r as? String) ?? ""
                    report(s.isEmpty ? "\(what): done" : s)
                }
            } catch {
                report("\(what) failed: \(error)", error: true)
                onError?()
            }
            refresh()
        }
    }

    private static func chooseScene(title: String, any: Bool = false) -> URL? {
        NSApp.activate(ignoringOtherApps: true)
        let p = NSOpenPanel()
        p.title = title
        // x32-diff also takes snippets and presets
        let exts = any ? ["scn", "snp", "chn", "efx", "rou"] : ["scn"]
        p.allowedContentTypes = exts.compactMap { UTType(filenameExtension: $0) }
        p.allowsOtherFileTypes = true
        return p.runModal() == .OK ? p.url : nil
    }

    private static func loadRouting(_ paths: DaemonPaths) -> (config: HostIOConfig, error: String?) {
        guard let text = try? String(contentsOf: paths.hostioURL, encoding: .utf8) else {
            return (.defaultConfig, nil)
        }
        do {
            return (try HostIOConfig.parse(toml: text), nil)
        } catch {
            return (.defaultConfig, "\(paths.hostioURL.lastPathComponent): \(error)")
        }
    }
}
