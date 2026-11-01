import Foundation

/// Mirror of x32-sim's `record::RecordReport` (`status.json` `record`, X051; absent from older
/// daemons).
public struct RecordReport: Codable, Equatable, Sendable {
    /// `off`, `recording` or `paused`.
    public var state: String
    /// Canonical tap names being recorded (`mainlr`, `bus/01-02`).
    public var taps: [String]
    public var files: [String]
    /// `s24` or `f32` (empty while off).
    public var format: String
    public var sampleRate: UInt32
    public var seconds: Double
    public var droppedFrames: UInt64
    public var overruns: UInt64
    public var error: String?
    /// Summary of the last finished recording.
    public var last: String?
    /// The X32 USB recorder emulation (X32-Edit's Recorder panel).
    public var usb: UsbRecordReport

    public init(state: String = "off", taps: [String] = [], files: [String] = [], format: String = "",
                sampleRate: UInt32 = 0, seconds: Double = 0, droppedFrames: UInt64 = 0,
                overruns: UInt64 = 0, error: String? = nil, last: String? = nil,
                usb: UsbRecordReport = UsbRecordReport()) {
        self.state = state
        self.taps = taps
        self.files = files
        self.format = format
        self.sampleRate = sampleRate
        self.seconds = seconds
        self.droppedFrames = droppedFrames
        self.overruns = overruns
        self.error = error
        self.last = last
        self.usb = usb
    }

    /// The control-socket recorder runs (paused included).
    public var isRecording: Bool { state != "off" }
    public var isPaused: Bool { state == "paused" }

    /// The folder holding the files (nil while off).
    public var folder: URL? {
        files.first.map { URL(filePath: $0).deletingLastPathComponent() }
    }

    /// `REC 0:12 mainlr bus/01-02`, `PAUSED 1:02:03 ...`, `Off`; dropped frames appended.
    public var summary: String {
        guard isRecording else { return "Off" }
        var s = "\(isPaused ? "PAUSED" : "REC") \(RecordCommand.clock(seconds)) \(taps.joined(separator: " "))"
        if droppedFrames > 0 { s += " (\(droppedFrames) frames dropped)" }
        return s
    }
}

/// Mirror of `record::UsbReport`.
public struct UsbRecordReport: Codable, Equatable, Sendable {
    /// `STOP`, `REC` or `PAUSE`.
    public var state: String
    public var file: String?
    public var seconds: Double
    public var droppedFrames: UInt64
    public var error: String?
    public var last: String?

    public init(state: String = "STOP", file: String? = nil, seconds: Double = 0,
                droppedFrames: UInt64 = 0, error: String? = nil, last: String? = nil) {
        self.state = state
        self.file = file
        self.seconds = seconds
        self.droppedFrames = droppedFrames
        self.error = error
        self.last = last
    }

    public var isRecording: Bool { state != "STOP" }
}

/// Sample format of a recording.
public enum RecordFormat: String, Sendable, CaseIterable {
    case s24, f32
    public var label: String { self == .s24 ? "24-bit" : "32-bit float" }
}

/// A tap offered by the menu's taps selector.
public struct RecordTapChoice: Identifiable, Hashable, Sendable {
    /// The tap as the daemon parses it (`mainlr`, `bus/01-02`).
    public var tap: String
    public var label: String
    public var id: String { tap }

    public init(_ tap: String, _ label: String) {
        self.tap = tap
        self.label = label
    }

    /// Common outputs: main LR, M/C, stereo bus pairs, matrix pairs, control room, the USB
    /// recorder patch and all card outputs.
    public static let presets: [RecordTapChoice] = {
        var v = [RecordTapChoice("mainlr", "Main LR"), RecordTapChoice("mc", "Mono / Centre")]
        for b in stride(from: 1, through: 15, by: 2) {
            v.append(RecordTapChoice(String(format: "bus/%02d-%02d", b, b + 1), "Bus \(b)-\(b + 1)"))
        }
        for m in stride(from: 1, through: 5, by: 2) {
            v.append(RecordTapChoice(String(format: "mtx/%02d-%02d", m, m + 1), "Matrix \(m)-\(m + 1)"))
        }
        v.append(RecordTapChoice("cr", "Control room"))
        v.append(RecordTapChoice("rec", "USB recorder patch"))
        v.append(RecordTapChoice("card/1-32", "Card out 1-32 (one 32-ch file)"))
        return v
    }()
}

/// Control-socket lines for the daemon's `record` command (see x32-sim `record.rs`).
public enum RecordCommand {
    public static let stop = "record stop"
    public static let pause = "record pause"
    public static let resume = "record resume"
    public static let status = "record status"

    /// Taps from a free-text field (space or comma separated).
    public static func customTaps(_ text: String) -> [String] {
        text.split(whereSeparator: { $0 == " " || $0 == "," }).map(String.init)
    }

    /// `record start <taps> <format> [dir]`, presets in `presets` order, then custom taps;
    /// duplicates dropped. Nil when no tap is selected.
    public static func start(selected: Set<String>, custom: String = "", format: RecordFormat = .s24,
                             folder: URL? = nil) -> String? {
        var taps = RecordTapChoice.presets.map(\.tap).filter { selected.contains($0) }
        for t in customTaps(custom) where !taps.contains(t) { taps.append(t) }
        guard !taps.isEmpty else { return nil }
        var line = "record start \(taps.joined(separator: " ")) \(format.rawValue)"
        if let f = folder { line += " \(f.path(percentEncoded: false))" }
        return line
    }

    /// `0:12`, `12:05`, `1:02:03`.
    public static func clock(_ seconds: Double) -> String {
        let s = max(0, Int(seconds))
        let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60)
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, sec) : String(format: "%d:%02d", m, sec)
    }
}
