import Foundation

/// Mirror of x32-sim's `control::DaemonStatus` (`<state-dir>/status.json`, schema fixture
/// `fixtures/control/status.json`). Fields added after X054 must be optional.
public struct DaemonStatus: Codable, Equatable, Sendable {
    public var running: Bool
    public var pid: Int32
    public var version: String
    public var updatedUnix: Double
    public var uptimeS: Double
    public var stateDir: String
    /// The `--scene` file the daemon started from.
    public var sceneFile: String?
    public var hostioPath: String?
    public var hostio: String
    public var audio: AudioReport?
    /// OSC server (omitted with `--no-osc`).
    public var osc: OscReport?
    public var virtualSoundcheck: Bool
    public var routing: RoutingReport?
    public var show: ShowReport?
    /// MIDI port and DAW remote (X057; absent with `--no-midi` and from older daemons).
    public var midi: MidiReport?
    /// A/B scene compare (X052; absent from older daemons).
    public var ab: ABReport?
    /// Recorder and USB recorder emulation (X051; absent from older daemons).
    public var record: RecordReport?
    /// Loudness meter and reference track (X056; absent from older daemons).
    public var loudness: LoudnessReport?

    /// Decode the JSON document the daemon writes.
    public static func decode(_ data: Data) throws -> DaemonStatus {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(DaemonStatus.self, from: data)
    }

    /// Whether this document describes a live daemon: it says it is running, was written in the
    /// last `maxAge` seconds and its process exists.
    public func isLive(now: Date = .now, maxAge: TimeInterval = 5,
                       processExists: (Int32) -> Bool = DaemonStatus.processExists) -> Bool {
        running && now.timeIntervalSince1970 - updatedUnix <= maxAge && processExists(pid)
    }

    /// `kill(pid, 0)`: the process exists (EPERM: exists but not ours).
    public static func processExists(_ pid: Int32) -> Bool {
        guard pid > 0 else { return false }
        return kill(pid, 0) == 0 || errno == EPERM
    }

    /// X32-Edit (and other `/xremote`) clients, 0 with OSC off.
    public var editClients: Int { osc?.xremoteClients ?? 0 }
}

/// Mirror of `control::AudioReport`.
public struct AudioReport: Codable, Equatable, Sendable {
    /// `driver` or `dummy`.
    public var mode: String
    public var attached: Bool
    public var rate: UInt32
    public var block: Int
    public var frames: UInt64
    public var loadPct: Double
    public var peakLoadPct: Double
    public var avgCycleUs: Double
    public var maxCycleUs: Double
    /// Driver ring underruns + overruns (absent from pre-X054 daemons).
    public var xruns: UInt64?
    public var bridges: [BridgeReport]
    public var message: String
}

/// Mirror of `hostio::BridgeReport`.
public struct BridgeReport: Codable, Equatable, Sendable, Identifiable {
    public var device: String
    public var channels: [Int]
    public var taps: [String]
    public var state: String
    public var fillMs: Double
    public var targetMs: Double
    public var latencyMs: Double?
    public var correctionPpm: Double
    public var driftPpm: Double
    public var underruns: UInt64
    public var resyncs: UInt64
    // X066 (absent from older daemons): raw ring content, whether the engine is delivering,
    // device rate / IO buffer, producer burst, device callbacks, reopens, clock disagreements.
    public var ringMs: Double?
    public var receiving: Bool?
    public var deviceRate: Double?
    public var deviceBuffer: UInt32?
    public var burstFrames: UInt32?
    public var callbacks: UInt64?
    public var reconnects: UInt64?
    public var clockSkews: UInt64?
    public var error: String?

    public var id: String { device }

    /// One line for the menu: `Running, latency 23.3 ms, fill 21.0/21.0 ms, drift -0.5 ppm`;
    /// `Waiting for audio` (priming while the engine delivers nothing: DAW / driver IO stopped);
    /// `Priming, fill 3.2/26.3 ms`; plus underruns and a clock warning.
    public var summary: String {
        if let e = error { return "\(state): \(e)" }
        var parts: [String]
        switch state {
        case "Running":
            let lat = latencyMs.map { String(format: "latency %.1f ms", $0) } ?? "latency –"
            parts = [state, lat, String(format: "fill %.1f/%.1f ms", fillMs, targetMs),
                     String(format: "drift %+.1f ppm", driftPpm)]
        case "Priming" where receiving == false:
            parts = ["Waiting for audio"]
        case "Priming":
            parts = [state, String(format: "fill %.1f/%.1f ms", max(fillMs, 0), targetMs)]
        default:
            parts = [state]
        }
        if underruns > 0 { parts.append("\(underruns) underrun\(underruns == 1 ? "" : "s")") }
        if let k = clockSkews, k > 0 { parts.append("clock mismatch") }
        return parts.joined(separator: ", ")
    }

    /// Device format, e.g. `48 kHz / 128, engine bursts 512` (nil from older daemons or while
    /// no device is open).
    public var deviceText: String? {
        guard let r = deviceRate, r > 0, let b = deviceBuffer else { return nil }
        let k = r.truncatingRemainder(dividingBy: 1000) == 0
            ? String(format: "%.0f kHz", r / 1000) : String(format: "%.1f kHz", r / 1000)
        var t = "\(k) / \(b)"
        if let f = burstFrames, f > 0 { t += ", engine bursts \(f)" }
        return t
    }
}

/// Mirror of `control::OscReport`.
public struct OscReport: Codable, Equatable, Sendable {
    /// Bound `ip:port`.
    public var addr: String
    public var name: String
    public var ip: String
    public var xremoteClients: Int
    public var subscriptions: Int
    public var requests: UInt64
}

/// Mirror of `console_host::RoutingReport`.
public struct RoutingReport: Codable, Equatable, Sendable {
    public var virtualSoundcheck: Bool
    /// `/config/routing`: `REC` or `PLAY`.
    public var `switch`: String
    public var attached: Bool
    public var cardStrips: Int
    public var soundcheckStrips: Int
    public var published: UInt64
}

/// Mirror of `control::ShowReport`.
public struct ShowReport: Codable, Equatable, Sendable {
    public var name: String
    /// `CUES`, `SCENES` or `SNIPPETS` (`/-prefs/show_control`).
    public var mode: String
    /// Last recalled position, -1 = none.
    public var position: Int
    /// Name of the item at `position`.
    public var item: String

    /// `Rivers: scene 003 "Verse"`, `Show: cue 012`, `Show: no position`.
    public var summary: String {
        let name = self.name.isEmpty ? "(unnamed show)" : self.name
        guard position >= 0 else { return "\(name): no position" }
        let kind = switch mode {
        case "SCENES": "scene"
        case "SNIPPETS": "snippet"
        default: "cue"
        }
        let idx = String(format: "%03d", position)
        return "\(name): \(kind) \(idx)" + (item.isEmpty ? "" : " \"\(item)\"")
    }
}

/// Mirror of `midi::MidiReport` (X057).
public struct MidiReport: Codable, Equatable, Sendable {
    /// CoreMIDI device name.
    public var port: String
    /// The CoreMIDI port exists.
    public var available: Bool
    public var error: String?
    /// `/-prefs/remote/ioenable`.
    public var ioenable: UInt32
    /// MIDI In/Out or Card MIDI enabled.
    public var enabled: Bool
    /// DAW remote: `OFF`, `MC`, `HUI` or `CC`.
    public var remote: String
    public var received: UInt64
    public var sent: UInt64
    /// Group section while the DAW remote is on.
    public var surface: SurfaceReport?
}

/// Mirror of `midi::daw::SurfaceReport` (X057).
public struct SurfaceReport: Codable, Equatable, Sendable {
    public var `protocol`: String
    public var connected: Bool
    public var layer: String
    public var sendsOnFader: Bool
    public var faders: [Double]
    public var select: [Bool]
    public var solo: [Bool]
    public var muteLeds: [Bool]
    public var names: [String]
}

/// Reads the status file.
public struct StatusReader: Sendable {
    public let url: URL

    public init(stateDir: URL) {
        url = stateDir.appending(path: DaemonPaths.statusFile)
    }

    /// The current document, or `nil` when there is none (or it is unreadable/partial).
    public func read() -> DaemonStatus? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? DaemonStatus.decode(data)
    }
}
