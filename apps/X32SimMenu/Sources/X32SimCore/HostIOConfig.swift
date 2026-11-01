import Foundation

/// An X32 output tap (mirror of `x32_hostio::Tap`, see `crates/x32-hostio/src/config.rs`).
/// Forked from wing-simulator WingSimMenu `HostIOConfig.swift` @ 957b406 (T064).
public enum TapKind: String, CaseIterable, Sendable, Identifiable {
    case local
    case aux
    case card
    case aes50a
    case aes50b
    case p16
    case cr
    case phones

    public var id: String { rawValue }

    /// Stereo taps (control room, phones) have L/R lanes; the others are numbered channels.
    public var isStereo: Bool { self == .cr || self == .phones }

    /// Lanes of the tap.
    public var width: Int {
        switch self {
        case .local, .p16: 16
        case .aux: 6
        case .card: 32
        case .aes50a, .aes50b: 48
        case .cr, .phones: 2
        }
    }

    public var label: String {
        switch self {
        case .local: "Local Out (XLR)"
        case .aux: "Aux Out"
        case .card: "Card Out"
        case .aes50a: "AES50-A"
        case .aes50b: "AES50-B"
        case .p16: "P16 (Ultranet)"
        case .cr: "Control Room"
        case .phones: "Phones"
        }
    }

    /// Accepts the aliases the Rust parser accepts (`Tap::from_name`).
    static func named(_ s: String) -> TapKind? {
        switch s.trimmingCharacters(in: .whitespaces).lowercased() {
        case "local", "local_out", "out", "xlr": .local
        case "aux", "aux_out": .aux
        case "card", "card_out", "usb", "usb_out": .card
        case "aes50a", "aes50-a", "aes50_a": .aes50a
        case "aes50b", "aes50-b", "aes50_b": .aes50b
        case "p16", "ultranet": .p16
        case "cr", "mon", "monitor", "control_room": .cr
        case "phones", "ph", "headphones": .phones
        default: nil
        }
    }
}

/// Which lanes of a stereo tap.
public enum StereoSide: String, CaseIterable, Sendable, Identifiable {
    case both = "L+R"
    case left = "L"
    case right = "R"
    public var id: String { rawValue }
}

/// Config error (message matches the Rust side's wording where it matters).
public struct HostIOError: Error, Equatable, Sendable, CustomStringConvertible {
    public let message: String
    public init(_ message: String) { self.message = message }
    public var description: String { message }
}

/// A tap reference: `card/31-32`, `local/1,3`, `cr`, `phones.L`.
public struct TapRef: Equatable, Sendable {
    public var kind: TapKind
    /// Stereo taps: lanes.
    public var side: StereoSide
    /// Flat taps: 1-based channels.
    public var channels: [Int]

    public init(kind: TapKind, side: StereoSide = .both, channels: [Int] = [1, 2]) {
        self.kind = kind
        self.side = side
        self.channels = channels
    }

    /// Number of bridged lanes.
    public var lanes: Int {
        if kind.isStereo { return side == .both ? 2 : 1 }
        return channels.count
    }

    /// Canonical text (`x32_hostio::parse_tap` input).
    public var text: String {
        if kind.isStereo {
            return kind.rawValue + (side == .both ? "" : ".\(side.rawValue)")
        }
        return "\(kind.rawValue)/\(ChannelList.format(channels))"
    }

    /// Same grammar as `parse_tap`, without `+` joins (one tap per route in the editor).
    public static func parse(_ raw: String) throws(HostIOError) -> TapRef {
        let s = raw.trimmingCharacters(in: .whitespaces)
        if s.isEmpty { throw HostIOError("empty tap") }
        if s.contains("+") {
            throw HostIOError("tap '\(s)': joined taps ('+') need TapRef.parseJoined")
        }
        let split = s.firstIndex { $0 == "/" || $0 == "." || $0.isWhitespace } ?? s.endIndex
        let kindText = String(s[..<split])
        var rest = Substring(s[split...])
        while let f = rest.first, f == "/" || f == "." { rest = rest.dropFirst() }
        let r = rest.trimmingCharacters(in: .whitespaces)
        guard let kind = TapKind.named(kindText) else {
            throw HostIOError("unknown tap '\(kindText)' in '\(s)' (local, aux, card, aes50a, aes50b, p16, cr, phones)")
        }
        if r.isEmpty {
            return kind.isStereo ? TapRef(kind: kind) : TapRef(kind: kind, channels: Array(1...kind.width))
        }
        if kind.isStereo {
            switch r.uppercased() {
            case "L": return TapRef(kind: kind, side: .left)
            case "R": return TapRef(kind: kind, side: .right)
            case "LR", "L/R", "L,R": return TapRef(kind: kind)
            default:
                guard let lanes = try? ChannelList.parse(r) else {
                    throw HostIOError("tap '\(s)': side must be L or R")
                }
                switch lanes {
                case [1]: return TapRef(kind: kind, side: .left)
                case [2]: return TapRef(kind: kind, side: .right)
                case [1, 2]: return TapRef(kind: kind)
                default: throw HostIOError("tap '\(s)': side must be L or R")
                }
            }
        }
        let chans = try ChannelList.parse(r)
        if let bad = chans.first(where: { $0 > kind.width }) {
            throw HostIOError("\(kind.rawValue) has \(kind.width) lanes, got \(bad)")
        }
        return TapRef(kind: kind, channels: chans)
    }
}

extension TapRef {
    /// `parse_tap` with `+` joins (`card/31+card/32`, `cr.L+phones.R`, X063): the parts in order,
    /// adjacent parts of the same tap merged (`card/31+card/32` -> `card/31/32`, `cr.L+cr.R` -> `cr`).
    /// The editor keeps one tap per route, so a joined route becomes one route per merged part.
    public static func parseJoined(_ raw: String) throws(HostIOError) -> [TapRef] {
        var out: [TapRef] = []
        for part in raw.split(separator: "+", omittingEmptySubsequences: false) {
            let t = try TapRef.parse(String(part))
            if var last = out.last, last.kind == t.kind {
                if t.kind.isStereo, last.side == .left, t.side == .right {
                    last.side = .both
                    out[out.count - 1] = last
                    continue
                }
                if !t.kind.isStereo, Set(last.channels).isDisjoint(with: t.channels) {
                    last.channels += t.channels
                    out[out.count - 1] = last
                    continue
                }
            }
            out.append(t)
        }
        return out
    }
}

/// 1-based channel lists: `1/2`, `45-46`, `1,3,5`.
public enum ChannelList {
    public static func parse(_ s: String) throws(HostIOError) -> [Int] {
        var out: [Int] = []
        for part in s.split(omittingEmptySubsequences: false, whereSeparator: { $0 == "/" || $0 == "," }) {
            let p = part.trimmingCharacters(in: .whitespaces)
            if p.isEmpty { throw HostIOError("empty channel in '\(s)'") }
            func num(_ t: Substring) throws(HostIOError) -> Int {
                guard let n = Int(t.trimmingCharacters(in: .whitespaces)), n > 0, n <= Int(UInt16.max) else {
                    throw HostIOError("bad channel '\(t)' in '\(s)' (1-based numbers)")
                }
                return n
            }
            if let dash = p.firstIndex(of: "-") {
                let a = try num(p[..<dash]), b = try num(p[p.index(after: dash)...])
                if a > b { throw HostIOError("descending range '\(p)'") }
                out.append(contentsOf: a...b)
            } else {
                out.append(try num(p[...]))
            }
        }
        return out
    }

    /// `[1,2]` -> `1/2`; runs of 3+ -> `a-b`; others `,`-joined.
    public static func format(_ chans: [Int]) -> String {
        if chans.count == 2 { return "\(chans[0])/\(chans[1])" }
        var parts: [String] = []
        var i = 0
        while i < chans.count {
            var j = i
            while j + 1 < chans.count, chans[j + 1] == chans[j] + 1 { j += 1 }
            parts.append(j - i >= 2 ? "\(chans[i])-\(chans[j])" : (i...j).map { String(chans[$0]) }.joined(separator: ","))
            i = j + 1
        }
        return parts.joined(separator: ",")
    }
}

/// One route: tap lanes -> device output channels.
public struct HostRoute: Equatable, Sendable, Identifiable {
    public var id = UUID()
    public var source: TapRef
    /// Device name or UID.
    public var device: String
    /// 1-based device output channels (one per tap lane).
    public var deviceChannels: [Int]
    /// Per-route extra latency override.
    public var latencyMs: Double?

    public init(source: TapRef, device: String, deviceChannels: [Int], latencyMs: Double? = nil) {
        self.source = source
        self.device = device
        self.deviceChannels = deviceChannels
        self.latencyMs = latencyMs
    }

    public static func == (a: HostRoute, b: HostRoute) -> Bool {
        a.source == b.source && a.device == b.device && a.deviceChannels == b.deviceChannels
            && a.latencyMs == b.latencyMs
    }

    /// `card/31/32 -> "My Interface" 1/2`
    public var mapLine: String {
        "\(source.text) -> \"\(device)\" \(ChannelList.format(deviceChannels))"
    }

    /// Parse a `map` line with one tap (see `parseAll` for `+` joins).
    public static func parse(_ line: String) throws(HostIOError) -> HostRoute {
        let routes = try parseAll(line)
        guard routes.count == 1 else {
            throw HostIOError("route '\(line)': joined taps ('+') make \(routes.count) routes")
        }
        return routes[0]
    }

    /// Parse a `map` line; a `+`-joined source becomes one route per tap (X063), each taking its
    /// share of the device channels in order: `cr+card/1 -> "X" 1/2/3` is `cr -> "X" 1/2` and
    /// `card/1 -> "X" 3`. x32-sim treats both forms the same (lanes per device).
    public static func parseAll(_ line: String) throws(HostIOError) -> [HostRoute] {
        guard let arrow = line.range(of: "->") else { throw HostIOError("route '\(line)': missing '->'") }
        let src = String(line[..<arrow.lowerBound])
        let dst = line[arrow.upperBound...].trimmingCharacters(in: .whitespaces)
        let device: String, chans: String
        if dst.hasPrefix("\"") {
            let rest = dst.dropFirst()
            guard let end = rest.firstIndex(of: "\"") else {
                throw HostIOError("route '\(line)': unterminated quote")
            }
            device = String(rest[..<end])
            chans = rest[rest.index(after: end)...].trimmingCharacters(in: .whitespaces)
        } else if let sp = dst.lastIndex(where: \.isWhitespace) {
            device = dst[..<sp].trimmingCharacters(in: .whitespaces)
            chans = dst[sp...].trimmingCharacters(in: .whitespaces)
        } else {
            throw HostIOError("route '\(line)': expected '<device> <channels>'")
        }
        return try split(TapRef.parseJoined(src), device, ChannelList.parse(chans))
    }

    /// One route per tap of `taps`, splitting `chans` by lanes.
    static func split(_ taps: [TapRef], _ device: String, _ chans: [Int],
                      latencyMs: Double? = nil) throws(HostIOError) -> [HostRoute] {
        let lanes = taps.reduce(0) { $0 + $1.lanes }
        if taps.count > 1, lanes != chans.count {
            throw HostIOError("route to '\(device)': tap has \(lanes) lanes but \(chans.count) device channels given")
        }
        var out: [HostRoute] = []
        var i = 0
        for tap in taps {
            let n = taps.count == 1 ? chans.count : tap.lanes
            out.append(try build(tap, device, Array(chans[i..<(i + n)]), latencyMs: latencyMs))
            i += n
        }
        return out
    }

    static func build(_ tap: TapRef, _ device: String, _ chans: [Int],
                      latencyMs: Double? = nil) throws(HostIOError) -> HostRoute {
        if device.isEmpty { throw HostIOError("empty device name") }
        if tap.lanes != chans.count {
            throw HostIOError("route to '\(device)': tap has \(tap.lanes) lanes but \(chans.count) device channels given")
        }
        return HostRoute(source: tap, device: device, deviceChannels: chans, latencyMs: latencyMs)
    }
}

/// The host-output config (`--hostio` TOML) the app edits.
public struct HostIOConfig: Equatable, Sendable {
    public var latencyMs: Double
    public var bufferFrames: Int?
    public var routes: [HostRoute]

    public init(latencyMs: Double = 5, bufferFrames: Int? = nil, routes: [HostRoute] = []) {
        self.latencyMs = latencyMs
        self.bufferFrames = bufferFrames
        self.routes = routes
    }

    /// Route device name meaning the system default output device (`x32_hostio::DEFAULT_OUTPUT`).
    public static let defaultOutputDevice = "default"

    /// The repo's example (`hostio.example.toml`): card out 31/32 -> default output 1/2.
    public static let defaultConfig = HostIOConfig(routes: [
        HostRoute(source: TapRef(kind: .card, channels: [31, 32]), device: defaultOutputDevice,
                  deviceChannels: [1, 2]),
    ])

    /// Same checks as `HostIoConfig::devices`: lane counts, and no device channel used twice.
    public func validate() throws(HostIOError) {
        if !(0...1000).contains(latencyMs) { throw HostIOError("latency_ms \(latencyMs) out of range 0..1000") }
        var used: [String: Set<Int>] = [:]
        for r in routes {
            if r.device.isEmpty { throw HostIOError("empty device name") }
            if r.source.lanes == 0 { throw HostIOError("\(r.source.text): no channels") }
            if r.source.lanes != r.deviceChannels.count {
                throw HostIOError("route to '\(r.device)': tap has \(r.source.lanes) lanes but \(r.deviceChannels.count) device channels given")
            }
            if let l = r.latencyMs, !(0...1000).contains(l) {
                throw HostIOError("latency_ms \(l) out of range 0..1000")
            }
            for c in r.deviceChannels {
                if c < 1 { throw HostIOError("device channels are 1-based") }
                if !used[r.device, default: []].insert(c).inserted {
                    throw HostIOError("device '\(r.device)' channel \(c) is mapped twice")
                }
            }
        }
    }

    /// TOML for `x32-sim --hostio`.
    public func toml() -> String {
        var s = "# Host output routing for x32-sim (--hostio), written by X32SimMenu.\n"
        s += "# Syntax: crates/x32-hostio/hostio.example.toml\n[hostio]\n"
        s += "latency_ms = \(Self.number(latencyMs))\n"
        if let b = bufferFrames { s += "buffer_frames = \(b)\n" }
        for r in routes {
            s += "\n[[hostio.route]]\nmap = \(Self.quote(r.mapLine))\n"
            if let l = r.latencyMs { s += "latency_ms = \(Self.number(l))\n" }
        }
        return s
    }

    /// Parse the TOML subset x32-sim accepts for host outputs: a `[hostio]` table (or its keys
    /// at top level) with `latency_ms`, `buffer_frames` and `[[hostio.route]]` entries in `map`
    /// or `source`/`device`/`channels` form.
    public static func parse(toml text: String) throws(HostIOError) -> HostIOConfig {
        var cfg = HostIOConfig()
        var section = ""  // "", "hostio", "route"
        var route: [String: TOMLValue]? = nil
        func flush() throws(HostIOError) {
            guard let r = route else { return }
            route = nil
            for k in r.keys where !["map", "source", "device", "channels", "latency_ms"].contains(k) {
                throw HostIOError("unknown route key '\(k)'")
            }
            var latency: Double? = nil
            if let l = r["latency_ms"] { latency = try l.number("latency_ms") }
            var built: [HostRoute]
            switch (r["map"], r["source"], r["device"], r["channels"]) {
            case (let m?, nil, nil, nil):
                built = try HostRoute.parseAll(m.string("map"))
            case (nil, let s?, let d?, let c?):
                built = try HostRoute.split(TapRef.parseJoined(s.string("source")), d.string("device"),
                                            ChannelList.parse(c.string("channels")))
            default:
                throw HostIOError("route needs either 'map' or all of 'source', 'device', 'channels'")
            }
            for i in built.indices { built[i].latencyMs = latency }
            cfg.routes += built
        }
        for (n, rawLine) in text.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            let line = TOMLValue.stripComment(String(rawLine)).trimmingCharacters(in: .whitespaces)
            if line.isEmpty { continue }
            if line.hasPrefix("[[") {
                try flush()
                let name = line.trimmingCharacters(in: CharacterSet(charactersIn: "[] "))
                guard name == "hostio.route" || name == "route" else {
                    throw HostIOError("line \(n + 1): unexpected table [[\(name)]]")
                }
                section = "route"
                route = [:]
                continue
            }
            if line.hasPrefix("[") {
                try flush()
                let name = line.trimmingCharacters(in: CharacterSet(charactersIn: "[] "))
                guard name == "hostio" else { throw HostIOError("line \(n + 1): unexpected table [\(name)]") }
                section = "hostio"
                continue
            }
            guard let eq = line.firstIndex(of: "=") else { throw HostIOError("line \(n + 1): expected key = value") }
            let key = line[..<eq].trimmingCharacters(in: .whitespaces)
            let value = try TOMLValue.parse(line[line.index(after: eq)...].trimmingCharacters(in: .whitespaces), line: n + 1)
            if section == "route" {
                route?[key] = value
            } else {
                switch key {
                case "latency_ms": cfg.latencyMs = try value.number(key)
                case "buffer_frames": cfg.bufferFrames = Int(try value.number(key))
                default: throw HostIOError("line \(n + 1): unknown key '\(key)'")
                }
            }
        }
        try flush()
        try cfg.validate()
        return cfg
    }

    static func number(_ v: Double) -> String {
        v == v.rounded() ? String(format: "%.1f", v) : String(v)
    }

    /// TOML literal string when possible, else a basic string.
    static func quote(_ s: String) -> String {
        if !s.contains("'") && !s.contains("\n") { return "'\(s)'" }
        return "\"" + s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") + "\""
    }
}

/// The scalar TOML values the hostio config uses.
enum TOMLValue: Equatable {
    case string(String)
    case number(Double)

    func string(_ key: String) throws(HostIOError) -> String {
        guard case .string(let s) = self else { throw HostIOError("'\(key)' must be a string") }
        return s
    }

    func number(_ key: String) throws(HostIOError) -> Double {
        guard case .number(let v) = self else { throw HostIOError("'\(key)' must be a number") }
        return v
    }

    static func parse(_ s: String, line: Int) throws(HostIOError) -> TOMLValue {
        if s.hasPrefix("'") {
            guard s.count >= 2, s.hasSuffix("'") else { throw HostIOError("line \(line): unterminated string") }
            return .string(String(s.dropFirst().dropLast()))
        }
        if s.hasPrefix("\"") {
            guard s.count >= 2, s.hasSuffix("\"") else { throw HostIOError("line \(line): unterminated string") }
            var out = ""
            var escape = false
            for c in s.dropFirst().dropLast() {
                if escape {
                    switch c {
                    case "n": out.append("\n")
                    case "t": out.append("\t")
                    default: out.append(c)
                    }
                    escape = false
                } else if c == "\\" {
                    escape = true
                } else {
                    out.append(c)
                }
            }
            return .string(out)
        }
        guard let v = Double(s.replacingOccurrences(of: "_", with: "")) else {
            throw HostIOError("line \(line): unsupported value '\(s)'")
        }
        return .number(v)
    }

    /// Drop a `#` comment that is not inside a string.
    static func stripComment(_ line: String) -> String {
        var quote: Character? = nil
        var prev: Character = " "
        for (i, c) in zip(line.indices, line) {
            if let q = quote {
                if c == q && !(q == "\"" && prev == "\\") { quote = nil }
            } else if c == "'" || c == "\"" {
                quote = c
            } else if c == "#" {
                return String(line[..<i])
            }
            prev = c
        }
        return line
    }
}
