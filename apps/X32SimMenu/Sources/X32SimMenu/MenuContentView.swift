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
            if model.isRunning {
                ABSection(model: model) {
                    openWindow(id: "diff")
                    NSApp.activate(ignoringOtherApps: true)
                }
                RecordSection(model: model)
                if let l = model.loudness {
                    LoudnessSection(model: model, loudness: l)
                }
            }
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
                Button("Uninstall…") { model.uninstall() }
                    .disabled(model.busy)
                    .help("Remove the audio driver, the command-line tools and this app")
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
                Button(model.isRunning ? "Load Scene…" : "Open Scene…") { model.openScene() }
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
                            .foregroundStyle(b.error != nil || b.underruns > 0 || (b.clockSkews ?? 0) > 0
                                ? .orange : .primary)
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
        b.deviceText.map { "\(b.summary)\n\($0)" } ?? b.summary
    }

    private func row(_ k: String, _ v: String) -> some View {
        GridRow {
            Text(k).foregroundStyle(.secondary).lineLimit(1)
            Text(v).lineLimit(2).textSelection(.enabled)
        }
    }
}

/// A/B compare (X052): switch between two mixes while playback runs, load / capture / save each
/// slot, diff A against B. All logic is in the daemon (`ab` command) and X32SimCore.
struct ABSection: View {
    @Bindable var model: AppModel
    let showDiff: () -> Void

    var body: some View {
        let ab = model.ab ?? ABReport()
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("A/B").font(.subheadline.bold())
                Picker("", selection: Binding(
                    get: { ab.activeSide },
                    set: { if let s = $0 { model.abSelect(s) } })) {
                    ForEach(ABSide.allCases, id: \.self) { s in
                        Text(s.label).tag(Optional(s))
                    }
                }
                .pickerStyle(.segmented)
                .frame(width: 90)
                .labelsHidden()
                Button("Toggle") { model.abToggle() }
                    .keyboardShortcut("t")
                    .disabled(!ab.ready)
                Spacer()
                Toggle("Safes", isOn: Binding(get: { ab.safes }, set: { model.abSafes($0) }))
                    .toggleStyle(.checkbox)
                    .help("Honour scene safes, Safe Main Levels and strip safes when switching")
            }
            ForEach(ABSide.allCases, id: \.self) { side in
                slotRow(side, ab.slot(side), active: ab.activeSide == side)
            }
            HStack {
                Button("Diff A/B") {
                    model.abDiff()
                    showDiff()
                }
                .disabled(!ab.ready)
                if ab.activeSide != nil {
                    Button("Leave A/B") { model.abOff() }
                }
            }
        }
        .disabled(model.busy)
    }

    private func slotRow(_ side: ABSide, _ slot: ABSlot?, active: Bool) -> some View {
        HStack {
            Text(side.label).font(.caption.bold()).frame(width: 14)
                .foregroundStyle(active ? Color.accentColor : .secondary)
            Text(slot?.label ?? "empty")
                .font(.caption).lineLimit(1).truncationMode(.middle)
                .foregroundStyle(slot == nil ? .secondary : .primary)
                .help(slot?.path ?? "")
            Spacer()
            Menu("…") {
                Button("Load into \(side.label)…") { model.abLoad(side) }
                Button("Capture Live Mix into \(side.label)") { model.abCapture(side) }
                Button("Save \(side.label) as Scene…") { model.abSave(side) }
                    .disabled(slot == nil)
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
        }
    }
}

/// Record outputs to WAV (X051): taps selector, format, Record / Pause / Stop, and the USB
/// recorder X32-Edit drives.
struct RecordSection: View {
    @Bindable var model: AppModel

    var body: some View {
        let rec = model.record ?? RecordReport()
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Record").font(.subheadline.bold())
                Text(rec.summary)
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(rec.isRecording && !rec.isPaused ? .red : .secondary)
                    .lineLimit(1).truncationMode(.tail)
                Spacer()
                if rec.isRecording {
                    Button(rec.isPaused ? "Resume" : "Pause") { model.recordPause(!rec.isPaused) }
                    Button("Stop") { model.recordStop() }
                } else {
                    Button("Record") { model.recordStart() }
                        .disabled(model.recordTaps.isEmpty
                                  && RecordCommand.customTaps(model.recordCustom).isEmpty)
                }
            }
            HStack {
                Menu("Taps (\(model.recordTaps.count + RecordCommand.customTaps(model.recordCustom).count))") {
                    ForEach(RecordTapChoice.presets) { c in
                        Toggle(c.label, isOn: Binding(
                            get: { model.recordTaps.contains(c.tap) },
                            set: { on in
                                if on { model.recordTaps.insert(c.tap) } else { model.recordTaps.remove(c.tap) }
                            }))
                    }
                }
                .fixedSize()
                TextField("more taps: ch/1-4 aux/1-2", text: $model.recordCustom)
                    .textFieldStyle(.roundedBorder)
                    .font(.caption)
                Picker("", selection: $model.recordFormat) {
                    ForEach(RecordFormat.allCases, id: \.self) { Text($0.label).tag($0) }
                }
                .labelsHidden()
                .fixedSize()
            }
            .disabled(rec.isRecording)
            if let e = rec.error {
                Text(e).font(.caption).foregroundStyle(.red)
            }
            HStack {
                if rec.usb.isRecording {
                    Text("USB recorder (X32-Edit): \(rec.usb.state) \(RecordCommand.clock(rec.usb.seconds))")
                        .font(.caption.monospacedDigit()).foregroundStyle(.red)
                } else if let last = rec.last {
                    Text(last).font(.caption).foregroundStyle(.secondary)
                        .lineLimit(1).truncationMode(.middle).help(last)
                }
                Spacer()
                Button("Recordings") { model.revealRecordings() }
                    .font(.caption)
            }
        }
        .disabled(model.busy)
    }
}

/// Loudness readout and reference track A/B (X056). Metering and playback run in the daemon
/// (`loudness` / `reference` commands); this only shows `status.json` and sends commands.
struct LoudnessSection: View {
    @Bindable var model: AppModel
    let loudness: LoudnessReport

    var body: some View {
        let r = loudness.reference
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Loudness").font(.subheadline.bold())
                Menu(loudness.source.isEmpty ? "off" : loudness.source) {
                    ForEach(LoudnessCommand.menuSources, id: \.self) { tap in
                        Button(tap) { model.loudnessSource(tap) }
                    }
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
                .help("Tap analysed (post fader)")
                Spacer()
                Button("Reset") { model.loudnessReset() }
                    .help("Restart integrated loudness, LRA and the true-peak max")
            }
            HStack(spacing: 12) {
                reading("I", LoudnessFormat.level(loudness.integrated), "LUFS")
                reading("S", LoudnessFormat.level(loudness.shortTerm), "LUFS")
                reading("TP", LoudnessFormat.level(loudness.truePeakMax), "dBTP",
                        warn: loudness.truePeakOver)
                if loudness.correlation != nil {
                    reading("Corr", LoudnessFormat.correlation(loudness.correlation), "",
                            warn: (loudness.correlation ?? 1) < 0)
                }
            }
            .help("I: integrated since reset · S: short-term (3 s) · TP: true-peak max · "
                  + "LRA \(LoudnessFormat.level(loudness.lra)) LU · PLR \(LoudnessFormat.level(loudness.plr)) LU")
            HStack {
                Toggle("Reference", isOn: Binding(get: { r.on }, set: { model.referenceOn($0) }))
                    .toggleStyle(.switch)
                    .controlSize(.mini)
                    .disabled(!r.ready)
                    .help("Replace the monitor on the control-room / phones outputs")
                Text(r.label)
                    .font(.caption).lineLimit(1).truncationMode(.middle)
                    .foregroundStyle(r.state == "error" ? .red : (r.ready ? .primary : .secondary))
                    .help(r.path ?? "")
                Spacer()
                Menu("…") {
                    Button("Load Reference…") { model.referenceLoad() }
                    Toggle("Loudness Match", isOn: Binding(
                        get: { r.matched }, set: { model.referenceMatch($0) }))
                    Button("Unload") { model.referenceUnload() }
                        .disabled(r.state == "empty")
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
            }
        }
        .disabled(model.busy)
    }

    private func reading(_ label: String, _ value: String, _ unit: String,
                         warn: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 3) {
            Text(label).font(.caption2).foregroundStyle(.secondary)
            Text(value).font(.system(.callout, design: .monospaced))
                .foregroundStyle(warn ? Color.orange : .primary)
            if !unit.isEmpty {
                Text(unit).font(.caption2).foregroundStyle(.secondary)
            }
        }
    }
}
