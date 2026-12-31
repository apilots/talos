// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "TalosSwift",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [
        .library(name: "TalosModels", targets: ["TalosModels"]),
        .library(name: "TalosWire", targets: ["TalosWire"]),
        .library(name: "TalosSDK", targets: ["TalosSDK"])
    ],
    targets: [
        .target(name: "TalosModels"),
        .target(name: "TalosWire", dependencies: ["TalosModels"]),
        .target(name: "TalosSDK", dependencies: ["TalosModels", "TalosWire"]),
        .executableTarget(name: "TalosS3Adapter", dependencies: ["TalosModels", "TalosWire", "TalosSDK"]),
        .testTarget(name: "SDKTests", dependencies: ["TalosModels", "TalosWire", "TalosSDK"])
    ]
)
