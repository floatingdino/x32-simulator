import Foundation

/// Mirror of x32-sim's `loudness::LoudnessReport` (`status.json` `loudness`, X056; absent from
/// older daemons). Levels in LUFS / LU / dBTP; nil = not measurable yet (or silence).
public struct LoudnessReport: Codable, Equatable, Sendable {
    /// Analysed tap: `main`, `mc`, `mon`, `bus 3`, `bus 1-2`, `mtx 1`, ... (empty: off).
    public var source: String
    /// An audio session feeds the analyser.
    public var attached: Bool
    public var rate: UInt32
    /// Audio analysed since the last reset (s).
    public var seconds: Double
    public var momentary: Double?
    public var shortTerm: Double?
    public var integrated: Double?
    public var lra: Double?
    public var momentaryMax: Double?
    public var shortTermMax: Double?
    /// True peak of the last second / since the reset (dBTP).
    public var truePeak: Double?
    public var truePeakMax: Double?
    /// Peak-to-loudness ratio (LU).
    public var plr: Double?
    /// Phase correlation -1...+1 (stereo taps only).
    public var correlation: Double?
    public var lapped: UInt64
    public var reference: ReferenceReport

    public init(source: String = "main", attached: Bool = false, rate: UInt32 = 0,
                seconds: Double = 0, momentary: Double? = nil, shortTerm: Double? = nil,
                integrated: Double? = nil, lra: Double? = nil, momentaryMax: Double? = nil,
                shortTermMax: Double? = nil, truePeak: Double? = nil, truePeakMax: Double? = nil,
                plr: Double? = nil, correlation: Double? = nil, lapped: UInt64 = 0,
                reference: ReferenceReport = ReferenceReport()) {
        self.source = source
        self.attached = attached
        self.rate = rate
        self.seconds = seconds
        self.momentary = momentary
        self.shortTerm = shortTerm
        self.integrated = integrated
        self.lra = lra
        self.momentaryMax = momentaryMax
        self.shortTermMax = shortTermMax
        self.truePeak = truePeak
        self.truePeakMax = truePeakMax
        self.plr = plr
        self.correlation = correlation
        self.lapped = lapped
        self.reference = reference
    }

    /// True-peak max above -1 dBTP (the usual streaming ceiling).
    public var truePeakOver: Bool { (truePeakMax ?? -.infinity) > -1.0 }

    /// `I -14.6  S -14.1  TP -0.4  Corr +0.82` (compact readout).
    public var summary: String {
        var parts = [
            "I \(LoudnessFormat.level(integrated))",
            "S \(LoudnessFormat.level(shortTerm))",
            "TP \(LoudnessFormat.level(truePeakMax))",
        ]
        if correlation != nil { parts.append("Corr \(LoudnessFormat.correlation(correlation))") }
        return parts.joined(separator: "  ")
    }
}

/// Mirror of `loudness::ReferenceReport`.
public struct ReferenceReport: Codable, Equatable, Sendable {
    /// `empty`, `loading`, `ready` or `error`.
    public var state: String
    public var path: String?
    public var name: String?
    public var error: String?
    /// Switched on (replaces the monitor on cr / phones).
    public var on: Bool
    /// The cr / phones outputs carry the reference right now.
    public var engaged: Bool
    /// Loudness match on.
    public var matched: Bool
    public var trimDb: Double
    /// Mix I - reference I (nil: match off or not measurable yet).
    public var matchDb: Double?
    /// Trim + match (dB).
    public var gainDb: Double
    public var integrated: Double?
    public var lra: Double?
    public var truePeakMax: Double?
    public var seconds: Double
    public var positionS: Double
    public var fileRate: UInt32

    public init(state: String = "empty", path: String? = nil, name: String? = nil,
                error: String? = nil, on: Bool = false, engaged: Bool = false,
                matched: Bool = true, trimDb: Double = 0, matchDb: Double? = nil,
                gainDb: Double = 0, integrated: Double? = nil, lra: Double? = nil,
                truePeakMax: Double? = nil, seconds: Double = 0, positionS: Double = 0,
                fileRate: UInt32 = 0) {
        self.state = state
        self.path = path
        self.name = name
        self.error = error
        self.on = on
        self.engaged = engaged
        self.matched = matched
        self.trimDb = trimDb
        self.matchDb = matchDb
        self.gainDb = gainDb
        self.integrated = integrated
        self.lra = lra
        self.truePeakMax = truePeakMax
        self.seconds = seconds
        self.positionS = positionS
        self.fileRate = fileRate
    }

    /// A clip is loaded (on / off possible).
    public var ready: Bool { state == "ready" }

    /// `reference-master.wav  -9.2 LUFS  match -5.4 dB`, `loading x.wav…`, `none`.
    public var label: String {
        let n = name ?? "reference"
        switch state {
        case "loading": return "loading \(n)…"
        case "error": return "error: \(error ?? "?")"
        case "ready":
            var s = "\(n)  \(LoudnessFormat.level(integrated)) LUFS"
            if matched { s += "  match \(LoudnessFormat.gain(matchDb))" }
            if trimDb != 0 { s += "  trim \(LoudnessFormat.gain(trimDb))" }
            return s
        default: return "none"
        }
    }
}

/// Number formatting for the loudness readout.
public enum LoudnessFormat {
    /// `-14.6`, `–` for nil.
    public static func level(_ v: Double?) -> String {
        guard let v else { return "–" }
        return String(format: "%.1f", v)
    }

    /// `+0.82`, `–`.
    public static func correlation(_ v: Double?) -> String {
        guard let v else { return "–" }
        return String(format: "%+.2f", v)
    }

    /// `-5.4 dB`, `+0.0 dB`, `– dB`.
    public static func gain(_ v: Double?) -> String {
        guard let v else { return "– dB" }
        return String(format: "%+.1f dB", v)
    }
}

/// Control-socket lines for the daemon's `loudness` / `reference` commands (x32-sim
/// `loudness.rs`).
public enum LoudnessCommand {
    public static let status = "loudness"
    public static let reset = "loudness reset"
    /// `tap`: `main`, `mc`, `mon`, `bus N`, `bus N-N+1`, `mtx N`, `mtx N-N+1`.
    public static func source(_ tap: String) -> String {
        "loudness source \(tap.trimmingCharacters(in: .whitespaces))"
    }

    /// Taps offered in the menu.
    public static let menuSources = ["main", "mc", "mon"]
        + (1...16).map { "bus \($0)" } + stride(from: 1, to: 16, by: 2).map { "bus \($0)-\($0 + 1)" }
        + (1...6).map { "mtx \($0)" } + stride(from: 1, to: 6, by: 2).map { "mtx \($0)-\($0 + 1)" }
}

public enum ReferenceCommand {
    public static func load(_ file: URL) -> String {
        "reference load \(file.path(percentEncoded: false))"
    }
    public static let unload = "reference unload"
    public static func on(_ on: Bool) -> String { "reference \(on ? "on" : "off")" }
    public static let toggle = "reference toggle"
    public static func match(_ on: Bool) -> String { "reference match \(on ? "on" : "off")" }
    public static func trim(_ db: Double) -> String { String(format: "reference trim %.1f", db) }
    public static let restart = "reference restart"
}
