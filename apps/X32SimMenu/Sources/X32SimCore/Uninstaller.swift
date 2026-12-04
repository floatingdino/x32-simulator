import Foundation

/// What "Uninstall" in the menu removes; the same set as `tools/dist/uninstall.sh`.
public struct UninstallPlan: Sendable, Equatable {
    /// Installed HAL driver bundle (root-owned: removed with an administrator prompt).
    public var driver: URL?
    /// The installed app bundle (moved to the Trash).
    public var app: URL?
    /// Installed command-line tools (deleted).
    public var tools: [URL]

    public init(driver: URL? = nil, app: URL? = nil, tools: [URL] = []) {
        self.driver = driver
        self.app = app
        self.tools = tools
    }

    public var isEmpty: Bool { driver == nil && app == nil && tools.isEmpty }

    /// One line per item, for the confirmation dialog.
    public var summary: [String] {
        var lines: [String] = []
        if let driver {
            lines.append("Audio driver \(driver.path(percentEncoded: false)) (asks for an administrator password and restarts macOS audio)")
        }
        if !tools.isEmpty {
            let dir = tools[0].deletingLastPathComponent().path(percentEncoded: false)
            lines.append("Command-line tools in \(dir): \(tools.map(\.lastPathComponent).joined(separator: ", "))")
        }
        if let app {
            lines.append("\(app.lastPathComponent) (moved to the Trash)")
        }
        return lines
    }
}

/// The administrator prompt was dismissed.
public struct UninstallCancelled: Error, Equatable, Sendable {
    public init() {}
}

/// Removes the driver, the installed tools and the app.
public enum Uninstaller {
    public static let driverURL =
        URL(filePath: "/Library/Audio/Plug-Ins/HAL/X32Simulator.driver", directoryHint: .notDirectory)
    public static let toolNames = ["x32-sim", "x32-render", "x32-diff"]

    /// What is installed. A development build (its Info.plist names a repo checkout) only
    /// offers the driver: its app bundle and binaries are build products, not an install.
    public static func plan(bundleURL: URL,
                            repoRoot: String?,
                            home: URL = FileManager.default.homeDirectoryForCurrentUser,
                            driverURL: URL = Uninstaller.driverURL) -> UninstallPlan
    {
        let fm = FileManager.default
        var plan = UninstallPlan()
        if fm.fileExists(atPath: driverURL.path(percentEncoded: false)) {
            plan.driver = driverURL
        }
        guard repoRoot?.isEmpty ?? true else { return plan }
        if bundleURL.pathExtension == "app" {
            plan.app = bundleURL
        }
        let bin = home.appending(path: ".local/bin", directoryHint: .isDirectory)
        plan.tools = toolNames.map { bin.appending(path: $0) }
            .filter { fm.fileExists(atPath: $0.path(percentEncoded: false)) }
        return plan
    }

    /// Shell command (run as root) that removes the driver and restarts coreaudiod.
    public static func privilegedCommand(driver: URL) -> String {
        let path = driver.path(percentEncoded: false).replacingOccurrences(of: "'", with: "'\\''")
        return "/bin/rm -rf '\(path)' && "
            + "{ /bin/launchctl kickstart -k system/com.apple.audio.coreaudiod || /usr/bin/killall coreaudiod; }"
    }

    /// AppleScript that runs `command` behind the standard administrator prompt.
    public static func appleScript(command: String) -> String {
        let escaped = command.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        return "do shell script \"\(escaped)\" with prompt "
            + "\"X32SimMenu wants to remove the X32 Simulator audio driver.\" with administrator privileges"
    }

    /// Remove the driver bundle (macOS asks for an administrator password). Throws
    /// `UninstallCancelled` when the prompt is dismissed, `ProcessFailure` otherwise.
    @concurrent
    public static func removeDriver(_ driver: URL) async throws {
        let p = Process()
        p.executableURL = URL(filePath: "/usr/bin/osascript")
        p.arguments = ["-e", appleScript(command: privilegedCommand(driver: driver))]
        let err = Pipe()
        p.standardOutput = FileHandle.nullDevice
        p.standardError = err
        p.standardInput = FileHandle.nullDevice
        try p.run()
        let stderr = String(decoding: err.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        p.waitUntilExit()
        guard p.terminationStatus == 0 else {
            if stderr.contains("-128") { throw UninstallCancelled() }
            throw ProcessFailure(stderr.isEmpty ? "osascript exited \(p.terminationStatus)" : stderr)
        }
    }

    /// Delete the tools and hand the app bundle to `trash` (default: the user's Trash).
    public static func removeUserFiles(_ plan: UninstallPlan,
                                       trash: (URL) throws -> Void = {
                                           try FileManager.default.trashItem(at: $0, resultingItemURL: nil)
                                       }) throws
    {
        for tool in plan.tools {
            try FileManager.default.removeItem(at: tool)
        }
        if let app = plan.app {
            try trash(app)
        }
    }
}
