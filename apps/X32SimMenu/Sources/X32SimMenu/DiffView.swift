import SwiftUI
import X32SimCore

/// "Compare scenes": `x32-diff A B [--only ...]`, report shown as text.
struct DiffView: View {
    @Bindable var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            fileRow("A", model.diffA, a: true)
            fileRow("B", model.diffB, a: false)
            HStack {
                Text("Only sections")
                TextField("all (e.g. eq, dyn, sends, routing)", text: $model.diffOnly)
                    .frame(width: 260)
                Spacer()
                if model.ab?.ready == true {
                    Button("Diff Live A/B") { model.abDiff() }
                        .help("The daemon's A/B slots, including edits made since loading")
                        .disabled(model.busy)
                }
                Button("Compare") { model.runDiff() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(model.diffA == nil || model.diffB == nil || model.busy)
            }
            Text("Current state is the daemon's autosave (state.scn), written 2 s after the last change.")
                .font(.caption).foregroundStyle(.secondary)
            if let e = model.diffError {
                Text(e).font(.caption).foregroundStyle(.red).textSelection(.enabled)
            }
            if let r = model.diffResult {
                HStack {
                    Text(r.differs ? "Different" : "Same").font(.headline)
                    Spacer()
                    Button("Copy") { model.copyDiff() }
                }
                ScrollView([.vertical, .horizontal]) {
                    Text(r.text.isEmpty ? "(no output)" : r.text)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(6)
                }
                .background(.background.secondary)
            } else {
                Spacer()
            }
        }
        .padding(16)
        .frame(minWidth: 640, minHeight: 420)
        .onAppear { model.prepareDiff() }
    }

    private func fileRow(_ label: String, _ url: URL?, a: Bool) -> some View {
        HStack {
            Text(label).font(.headline).frame(width: 18)
            Text(url.map(display) ?? "choose a file")
                .lineLimit(1).truncationMode(.middle)
                .foregroundStyle(url == nil ? .secondary : .primary)
                .help(url?.path(percentEncoded: false) ?? "")
            Spacer()
            Button("Choose…") { model.chooseDiffFile(a: a) }
            Button("Current State") { model.useCurrentState(a: a) }
        }
    }

    private func display(_ url: URL) -> String {
        url == model.paths.stateURL ? "Current state (state.scn)" : url.path(percentEncoded: false)
    }
}
