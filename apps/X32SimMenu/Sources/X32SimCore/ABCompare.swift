import Foundation

/// Mirror of x32-sim's `ab::AbReport` (`status.json` `ab`, X052; absent from older daemons).
public struct ABReport: Codable, Equatable, Sendable {
    /// `A`, `B` or nil (A/B not engaged).
    public var active: String?
    /// Switches honour scene safes, Safe Main Levels and strip safes.
    public var safes: Bool
    public var a: ABSlot?
    public var b: ABSlot?

    public init(active: String? = nil, safes: Bool = true, a: ABSlot? = nil, b: ABSlot? = nil) {
        self.active = active
        self.safes = safes
        self.a = a
        self.b = b
    }

    public func slot(_ side: ABSide) -> ABSlot? { side == .a ? a : b }
    public var activeSide: ABSide? { active.flatMap { ABSide(rawValue: $0.lowercased()) } }
    /// Both slots hold a mix (toggle and diff are possible).
    public var ready: Bool { a != nil && b != nil }
}

/// Mirror of `ab::SlotReport`.
public struct ABSlot: Codable, Equatable, Sendable {
    /// Scene name (header).
    public var name: String
    /// File loaded from / last saved to (nil: captured, never saved).
    public var path: String?
    /// `file` or `live`.
    public var source: String
    public var unknownLines: Int

    public init(name: String, path: String?, source: String, unknownLines: Int = 0) {
        self.name = name
        self.path = path
        self.source = source
        self.unknownLines = unknownLines
    }

    /// `riversxsam.scn` / `"Mix B" (captured)`.
    public var label: String {
        if let p = path { return URL(filePath: p).lastPathComponent }
        return "\"\(name)\" (captured)"
    }
}

public enum ABSide: String, Sendable, CaseIterable {
    case a, b
    public var label: String { rawValue.uppercased() }
    public var other: ABSide { self == .a ? .b : .a }
}

/// Control-socket lines for the daemon's `ab` command (see x32-sim `ab.rs`).
public enum ABCommand {
    public static func select(_ s: ABSide) -> String { "ab \(s.rawValue)" }
    public static let toggle = "ab toggle"
    public static let off = "ab off"
    public static func load(_ s: ABSide, _ file: URL) -> String {
        "ab load \(s.rawValue) \(file.path(percentEncoded: false))"
    }
    public static func capture(_ s: ABSide, name: String? = nil) -> String {
        let n = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return "ab capture \(s.rawValue)" + (n.isEmpty ? "" : " \(n)")
    }
    public static func save(_ s: ABSide, _ file: URL) -> String {
        "ab save \(s.rawValue) \(file.path(percentEncoded: false))"
    }
    /// `only`: x32-diff section keywords (space or comma separated; empty: all).
    public static func diff(only: String = "") -> String {
        let secs = only.split(whereSeparator: { $0 == " " || $0 == "," }).joined(separator: ",")
        return secs.isEmpty ? "ab diff" : "ab diff \(secs)"
    }
    public static func safes(_ on: Bool) -> String { "ab safes \(on ? "on" : "off")" }

    /// The `ab diff` reply (`{"differs":..,"changes":..,"text":..}`) as a `SceneDiff`.
    public static func decodeDiff(_ reply: String) throws -> SceneDiff {
        struct Reply: Decodable { var differs: Bool; var text: String }
        let r = try JSONDecoder().decode(Reply.self, from: Data(reply.utf8))
        return SceneDiff(text: r.text, differs: r.differs)
    }

    /// Default file name for saving slot `s`: the slot's file name, else its scene name.
    public static func suggestedFileName(_ slot: ABSlot?) -> String {
        if let p = slot?.path { return URL(filePath: p).lastPathComponent }
        let base = (slot?.name ?? "").replacingOccurrences(of: "/", with: "-")
            .trimmingCharacters(in: .whitespaces)
        return (base.isEmpty ? "Mix" : base) + ".scn"
    }
}
