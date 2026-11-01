// swift-tools-version: 6.2
// X32SimMenu: menu-bar control app for the x32-sim daemon (X054). Build the .app with build.sh.
// Forked from wing-simulator apps/WingSimMenu @ 957b406 (T064).
import PackageDescription

let package = Package(
    name: "X32SimMenu",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "X32SimMenu", targets: ["X32SimMenu"]),
    ],
    targets: [
        // UI-free logic (status, control socket, hostio TOML, devices, daemon process): testable.
        .target(
            name: "X32SimCore",
            swiftSettings: [.enableUpcomingFeature("NonisolatedNonsendingByDefault")]
        ),
        .executableTarget(
            name: "X32SimMenu",
            dependencies: ["X32SimCore"],
            swiftSettings: [
                .defaultIsolation(MainActor.self),
                .enableUpcomingFeature("NonisolatedNonsendingByDefault"),
            ]
        ),
        .testTarget(name: "X32SimCoreTests", dependencies: ["X32SimCore"]),
    ]
)
