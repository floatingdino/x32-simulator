import Foundation

/// A helper process failed (its stderr).
public struct ProcessFailure: Error, Equatable, Sendable, CustomStringConvertible {
    public let message: String
    public init(_ message: String) { self.message = message }
    public var description: String { message }
}

/// Result of `x32-diff a b`.
public struct SceneDiff: Equatable, Sendable {
    /// The report text.
    public var text: String
    /// Exit code 1: the files differ (0: same).
    public var differs: Bool

    public init(text: String, differs: Bool) {
        self.text = text
        self.differs = differs
    }
}

/// Starting x32-sim and running x32-diff.
public enum DaemonProcess {
    /// Command line for a daemon started by the app: its state dir, the app-managed hostio
    /// TOML when it exists, and an optional scene file to start from. No virtual soundcheck flag:
    /// the daemon uses the setting persisted in `<state-dir>/virtual-soundcheck`.
    public static func arguments(paths: DaemonPaths, hostioExists: Bool, scene: URL?) -> [String] {
        var args = ["--state-dir", paths.stateDir.path(percentEncoded: false)]
        if hostioExists {
            args += ["--hostio", paths.hostioURL.path(percentEncoded: false)]
        }
        if let scene {
            args += ["--scene", scene.path(percentEncoded: false)]
        }
        return args
    }

    /// Launch `binary` with `arguments`, stdout/stderr appended to the log file.
    public static func launch(binary: URL, paths: DaemonPaths, scene: URL?) throws -> Process {
        let fm = FileManager.default
        try fm.createDirectory(at: paths.stateDir, withIntermediateDirectories: true)
        let logPath = paths.logURL.path(percentEncoded: false)
        if !fm.fileExists(atPath: logPath) {
            fm.createFile(atPath: logPath, contents: nil)
        }
        let log = try FileHandle(forWritingTo: paths.logURL)
        try log.seekToEnd()
        let p = Process()
        p.executableURL = binary
        p.arguments = arguments(paths: paths,
                                hostioExists: fm.fileExists(atPath: paths.hostioURL.path(percentEncoded: false)),
                                scene: scene)
        p.standardOutput = log
        p.standardError = log
        p.standardInput = FileHandle.nullDevice
        try p.run()
        return p
    }

    /// Last `maxLines` lines of the daemon log (for error reports).
    public static func logTail(paths: DaemonPaths, maxLines: Int = 5) -> String {
        guard let data = try? Data(contentsOf: paths.logURL) else { return "" }
        let lines = String(decoding: data.suffix(16_384), as: UTF8.self)
            .split(separator: "\n").suffix(maxLines)
        return lines.joined(separator: "\n")
    }

    /// `x32-diff <a> <b> [extra]` (text report). Exit 0 = same, 1 = different; anything else
    /// throws the tool's stderr.
    @concurrent
    public static func diff(x32Diff: URL, _ a: URL, _ b: URL, extra: [String] = []) async throws -> SceneDiff {
        let p = Process()
        p.executableURL = x32Diff
        p.arguments = [a.path(percentEncoded: false), b.path(percentEncoded: false)] + extra
        let out = Pipe(), err = Pipe()
        p.standardOutput = out
        p.standardError = err
        p.standardInput = FileHandle.nullDevice
        try p.run()
        // read both pipes before waiting so a large diff cannot block the child
        async let errData = Task.detached { err.fileHandleForReading.readDataToEndOfFile() }.value
        let outData = out.fileHandleForReading.readDataToEndOfFile()
        let stderr = await errData
        p.waitUntilExit()
        let text = String(decoding: outData, as: UTF8.self)
        switch p.terminationStatus {
        case 0: return SceneDiff(text: text, differs: false)
        case 1: return SceneDiff(text: text, differs: true)
        default:
            let msg = String(decoding: stderr, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            throw ProcessFailure(msg.isEmpty ? "x32-diff exited \(p.terminationStatus)" : msg)
        }
    }
}

/// x32-sim's `scene-load <path>` control command (X063): recall a `.scn` into the running console
/// without restarting the daemon.
public enum SceneCommand {
    public static func load(_ file: URL) -> String {
        "scene-load \(file.path(percentEncoded: false))"
    }

    /// The daemon predates `scene-load` (it answered `err unknown command "scene-load"`): the app
    /// falls back to restarting it with `--scene`.
    public static func isUnsupported(_ error: Error) -> Bool {
        guard case .daemon(let m)? = error as? ControlError else { return false }
        return m.contains("unknown command") && m.contains("scene-load")
    }
}
