import SwiftUI
import X32SimCore

/// The menu-bar window: status, daemon, scene/show, soundcheck and window actions.
struct MenuContentView: View {
    @Bindable var model: AppModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header
            if let s = model.status {
                StatusGrid(status: s)
            }
            if let n = model.newerBuild, !model.useNewerBuild {
                staleWarning(n.found, n.newer)
            }
            Divider()
            daemonButtons
            Divider()
            sceneSection
            Toggle("Virtual soundcheck (card in → recorded channels)", isOn: Binding(
                get: { model.soundcheck },
                set: { model.setSoundcheck($0) }))
                .disabled(model.busy)
                .help(model.isRunning
                      ? "Switches live and is remembered for the next start."
                      : "Applies from the next start.")
            Divider()
            HStack {
                Button("Host Output Routing…") {
                    model.reloadDevices()
                    openWindow(id: "routing")
                    NSApp.activate(ignoringOtherApps: true)
                }
                Button("Compare Scenes…") {
                    model.prepareDiff()
                    openWindow(id: "diff")
                    NSApp.activate(ignoringOtherApps: true)
                }
            }
            HStack {
                Button("Log") { model.openLog() }
                Button("State Folder") { model.revealStateDir() }
            }
            if let m = model.message {
                Text(m)
                    .font(.caption)
                    .foregroundStyle(model.isError ? .red : .secondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Divider()
            HStack {
                Spacer()
                Button("Quit X32SimMenu") { NSApp.terminate(nil) }
                    .keyboardShortcut("q")
            }
        }
        .padding(14)
        .frame(width: 400)
        .onAppear { model.startPolling() }
    }

    private var header: some View {
        HStack {
            Circle()
                .fill(model.isRunning ? Color.green : Color.secondary)
                .frame(width: 9, height: 9)
            if let s = model.status {
                Text("x32-sim \(s.version) running").font(.headline)
                Spacer()
                Text("pid \(String(s.pid))\(model.startedHere ? "" : " (external)")")
                    .font(.caption).foregroundStyle(.secondary)
            } else {
                Text(model.startedHere ? "x32-sim starting…" : "x32-sim stopped").font(.headline)
                Spacer()
            }
        }
    }

    private func staleWarning(_ found: URL, _ newer: URL) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Stale x32-sim: \(found.path(percentEncoded: false)) is older than \(newer.path(percentEncoded: false)).")
                .font(.caption).foregroundStyle(.orange)
                .fixedSize(horizontal: false, vertical: true)
            Button("Use Newer Build") { model.adoptNewerBuild() }
                .controlSize(.small)
        }
    }

    private var daemonButtons: some View {
        HStack {
            if model.isRunning {
                Button("Stop x32-sim") { model.stop() }
            } else {
                Button("Start x32-sim") { model.start() }
                    .disabled(model.startedHere)
            }
            if model.busy { ProgressView().controlSize(.small) }
        }
    }

    private var sceneSection: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Scene file: \(model.sceneFile?.lastPathComponent ?? "none")\(model.isRunning || model.sceneFile == nil ? "" : " (on start)")")
                .font(.subheadline)
                .help(model.sceneFile?.path(percentEncoded: false) ?? "")
            if let show = model.status?.show {
                Text("Show \(show.summary)").font(.subheadline)
                    .help("Show control: \(show.mode)")
            }
            HStack {
                Button(model.isRunning ? "Open Scene (restart)…" : "Open Scene…") { model.openScene() }
                Button("Reveal") { model.revealSceneFile() }.disabled(model.sceneFile == nil)
            }
        }
        .disabled(model.busy)
    }
}

/// Live engine numbers.
struct StatusGrid: View {
    let status: DaemonStatus

    var body: some View {
        Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 4) {
            if let o = status.osc {
                row("X32-Edit clients", "\(o.xremoteClients)")
                row("OSC", "\(o.addr)  (\(o.name))")
            } else {
                row("OSC", "off")
            }
            if let a = status.audio {
                if a.attached {
                    row("Audio", a.mode == "driver" ? "driver attached, \(a.rate) Hz" : "dummy clock, \(a.rate) Hz")
                    row("Load", String(format: "%.1f%% (peak %.1f%%)", a.loadPct, a.peakLoadPct))
                    let xruns = a.xruns ?? 0
                    row("Xruns", "\(xruns)")
                        .foregroundStyle(xruns > 0 ? .orange : .primary)
                    if a.bridges.isEmpty {
                        row("Host outputs", "none")
                    }
                    ForEach(a.bridges) { b in
                        row(b.device, bridgeText(b))
                    }
                } else {
                    row("Audio", a.message.replacingOccurrences(of: "audio: ", with: ""))
                }
            } else {
                row("Audio", "off")
            }
            if let r = status.routing {
                row("Routing", "\(r.switch), \(r.cardStrips) strips from card in")
            }
        }
        .font(.callout)
    }

    private func bridgeText(_ b: BridgeReport) -> String {
        if let e = b.error { return "\(b.state): \(e)" }
        let lat = b.latencyMs.map { String(format: "latency %.1f ms", $0) } ?? "latency –"
        return "\(b.state), \(lat)" + (b.underruns > 0 ? ", \(b.underruns) underruns" : "")
    }

    private func row(_ k: String, _ v: String) -> some View {
        GridRow {
            Text(k).foregroundStyle(.secondary).lineLimit(1)
            Text(v).lineLimit(2).textSelection(.enabled)
        }
    }
}
