import AppKit
import SwiftUI
import X32SimCore

/// Entry point. `--smoke-test` (smoke.sh, `make app`) runs headless: it never starts
/// NSApplication, so nothing appears on the desktop, and it never starts a daemon.
@main
enum Main {
    static func main() {
        if CommandLine.arguments.contains("--smoke-test") {
            print(SmokeTest.run())
            exit(0)
        }
        X32SimMenuApp.main()
    }
}

/// Menu-bar control app for the x32-sim daemon (X054).
struct X32SimMenuApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        MenuBarExtra {
            MenuContentView(model: model)
        } label: {
            Image(systemName: model.isRunning ? "slider.vertical.3" : "slider.horizontal.below.rectangle")
                .accessibilityLabel(model.isRunning ? "X32 Sim running" : "X32 Sim stopped")
        }
        .menuBarExtraStyle(.window)

        Window("Host Output Routing", id: "routing") {
            RoutingView(model: model)
        }
        .windowResizability(.contentSize)

        Window("Compare Scenes", id: "diff") {
            DiffView(model: model)
        }
    }
}

/// The file side of the app model, without UI: status, routing file, binaries.
enum SmokeTest {
    static func run() -> String {
        let paths = DaemonPaths.standard()
        let live = StatusReader(stateDir: paths.stateDir).read().map { $0.isLive() } ?? false
        let routing = (try? String(contentsOf: paths.hostioURL, encoding: .utf8))
            .map { (try? HostIOConfig.parse(toml: $0)) != nil ? "hostio.toml ok" : "hostio.toml invalid" }
            ?? "no hostio.toml"
        let loc = BinaryLocator.standard()
        let bins = ["x32-sim", "x32-diff"].map { "\($0) \(loc.find($0) == nil ? "missing" : "found")" }
        return "X32SimMenu smoke: ok (state dir \(paths.stateDir.path(percentEncoded: false)), daemon "
            + "\(live ? "running" : "stopped"), \(routing), \(bins.joined(separator: ", ")))"
    }
}
