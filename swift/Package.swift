// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "XActool",
    products: [.library(name: "XActool", targets: ["XActool"])],
    targets: [
        .systemLibrary(name: "CXActool"),
        .target(name: "XActool", dependencies: ["CXActool"], linkerSettings: [
            .linkedLibrary("xactool.dll", .when(platforms: [.windows])),
            .linkedLibrary("xactool", .when(platforms: [.macOS, .linux]))
        ]),
        .testTarget(name: "XActoolTests", dependencies: ["XActool"])
    ]
)
