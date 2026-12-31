// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "AvatarAssets",
    products: [.library(name: "AvatarAssets", targets: ["AvatarAssets"])],
    targets: [
        .target(name: "AvatarAssets", path: ".", exclude: ["tools", "README.md"], sources: ["AvatarAssets.swift"], resources: [.copy("assets")])
    ]
)
