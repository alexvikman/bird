// swift-tools-version:5.9
// Bird's menu bar app. Build it into build/Bird.app with ./build.sh.
import PackageDescription

let package = Package(
    name: "BirdBar",
    platforms: [.macOS(.v13)],
    targets: [
        .executableTarget(name: "BirdBar", path: "Sources/BirdBar"),
        .testTarget(
            name: "BirdBarTests",
            dependencies: ["BirdBar"],
            path: "Tests/BirdBarTests",
            // Command Line Tools' swiftbuild omits the testing macro plugin
            // search path during emit-module; harmless when Xcode is used.
            swiftSettings: [
                .unsafeFlags(["-plugin-path", "/Library/Developer/CommandLineTools/usr/lib/swift/host/plugins/testing"]),
            ]
        ),
    ]
)
