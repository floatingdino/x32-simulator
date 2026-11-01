import Foundation

/// Where the daemon keeps its state and where its binaries are.
public struct DaemonPaths: Sendable, Equatable {
    public static let statusFile = "status.json"
    public static let socketFile = "control.sock"
    public static let hostioFile = "hostio.toml"
    /// Autosaved console state (x32-sim `persist.rs`): the "current" side of a scene compare.
    public static let stateFile = "state.scn"
    /// Persisted virtual soundcheck setting (x32-sim `control::SOUNDCHECK_FILE`).
    public static let soundcheckFile = "virtual-soundcheck"
    public static let logFile = "x32-sim.log"
    /// Info.plist key build.sh sets to the repo root (fallback binary location).
    public static let repoRootKey = "X32SimRepoRoot"

    public var stateDir: URL

    public init(stateDir: URL) {
        self.stateDir = stateDir
    }

    /// `$X32SIM_STATE_DIR`, else `~/Library/Application Support/X32Simulator` (the daemon's
    /// default `--state-dir`).
    public static func standard(environment: [String: String] = ProcessInfo.processInfo.environment)
        -> DaemonPaths
    {
        if let d = environment["X32SIM_STATE_DIR"], !d.isEmpty {
            return DaemonPaths(stateDir: URL(filePath: d, directoryHint: .isDirectory))
        }
        let home = FileManager.default.homeDirectoryForCurrentUser
        return DaemonPaths(stateDir: home.appending(path: "Library/Application Support/X32Simulator",
                                                    directoryHint: .isDirectory))
    }

    public var statusURL: URL { stateDir.appending(path: Self.statusFile) }
    public var socketURL: URL { stateDir.appending(path: Self.socketFile) }
    public var hostioURL: URL { stateDir.appending(path: Self.hostioFile) }
    public var stateURL: URL { stateDir.appending(path: Self.stateFile) }
    public var soundcheckURL: URL { stateDir.appending(path: Self.soundcheckFile) }
    public var logURL: URL { stateDir.appending(path: Self.logFile) }

    /// The persisted virtual soundcheck setting (`nil`: none saved, the daemon defaults to on).
    public func savedSoundcheck() -> Bool? {
        guard let t = try? String(contentsOf: soundcheckURL, encoding: .utf8) else { return nil }
        switch t.trimmingCharacters(in: .whitespacesAndNewlines) {
        case "on": return true
        case "off": return false
        default: return nil
        }
    }

    /// Write the setting the daemon reads at its next start (same format as x32-sim writes).
    public func saveSoundcheck(_ on: Bool) throws {
        try FileManager.default.createDirectory(at: stateDir, withIntermediateDirectories: true)
        try Data((on ? "on\n" : "off\n").utf8).write(to: soundcheckURL, options: .atomic)
    }
}

/// Finds the `x32-sim` / `x32-diff` executables.
public struct BinaryLocator: Sendable {
    /// Candidate directories in order.
    public var searchDirs: [URL]

    public init(searchDirs: [URL]) {
        self.searchDirs = searchDirs
    }

    /// `$X32SIM_BIN_DIR`, the app bundle's `Contents/Resources/bin`, `<repo>/target/release`
    /// from the bundle's `X32SimRepoRoot` key, then `$PATH`.
    public static func standard(bundle: Bundle = .main,
                                environment: [String: String] = ProcessInfo.processInfo.environment)
        -> BinaryLocator
    {
        var dirs: [URL] = []
        if let d = environment["X32SIM_BIN_DIR"], !d.isEmpty {
            dirs.append(URL(filePath: d, directoryHint: .isDirectory))
        }
        if let r = bundle.resourceURL {
            dirs.append(r.appending(path: "bin", directoryHint: .isDirectory))
        }
        if let root = bundle.object(forInfoDictionaryKey: DaemonPaths.repoRootKey) as? String, !root.isEmpty {
            dirs.append(URL(filePath: root, directoryHint: .isDirectory)
                .appending(path: "target/release", directoryHint: .isDirectory))
        }
        // apps launched from Finder get a minimal PATH; add the usual install locations
        let path = (environment["PATH"] ?? "") + ":/opt/homebrew/bin:/usr/local/bin:"
            + FileManager.default.homeDirectoryForCurrentUser.appending(path: ".cargo/bin").path(percentEncoded: false)
        for p in path.split(separator: ":") where !p.isEmpty {
            let u = URL(filePath: String(p), directoryHint: .isDirectory)
            if !dirs.contains(u) { dirs.append(u) }
        }
        return BinaryLocator(searchDirs: dirs)
    }

    /// First executable named `name`.
    public func find(_ name: String) -> URL? {
        searchDirs.lazy
            .map { $0.appending(path: name) }
            .first { FileManager.default.isExecutableFile(atPath: $0.path(percentEncoded: false)) }
    }

    /// A build of `name` in a later search directory that is newer than the one `find` returns:
    /// a bundled copy shadowing a fresher `<repo>/target/release` build. `nil` when the found
    /// binary is the newest (or there is only one). `slack` ignores copy-time noise.
    public func newerBuild(of name: String, slack: TimeInterval = 2) -> (found: URL, newer: URL)? {
        guard let found = find(name), let foundTime = Self.modified(found) else { return nil }
        let newest = searchDirs.map { $0.appending(path: name) }
            .filter { $0 != found && FileManager.default.isExecutableFile(atPath: $0.path(percentEncoded: false)) }
            .compactMap { url in Self.modified(url).map { (url, $0) } }
            .filter { $0.1.timeIntervalSince(foundTime) > slack }
            .max { $0.1 < $1.1 }
        return newest.map { (found, $0.0) }
    }

    private static func modified(_ url: URL) -> Date? {
        try? FileManager.default.attributesOfItem(atPath: url.path(percentEncoded: false))[.modificationDate] as? Date
    }
}
