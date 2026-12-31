// swift-tools-version: 5.10
import PackageDescription

let models = Target.Dependency.product(name: "TalosModels", package: "swift")
let sdk = Target.Dependency.product(name: "TalosSDK", package: "swift")

let package = Package(
    name: "TalosMobile",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [
        .library(name: "Features", targets: ["AccountFeature", "SessionsFeature", "SessionStorage"])
    ],
    dependencies: [
        .package(path: "../../sdk/swift"),
        .package(path: "../shared/agent-avatar"),
        .package(url: "https://github.com/gonzalezreal/swift-markdown-ui.git", exact: "2.4.1")
    ],
    targets: [
        .target(name: "SessionStorage", dependencies: [models]),
        .target(name: "TalosUI"),
        .target(name: "AgentsFeature", dependencies: [
            models, "TalosUI", .product(name: "AvatarAssets", package: "agent-avatar")
        ], path: "Sources/Features/Agents"),
        .target(name: "AccountFeature", dependencies: [models, "TalosUI"], path: "Sources/Features/Account"),
        .target(name: "WorkspaceFeature", dependencies: [models, "TalosUI"], path: "Sources/Features/Workspace"),
        .target(name: "ProjectsFeature", dependencies: [models, "TalosUI"], path: "Sources/Features/Projects"),
        .target(name: "ExecutionFeature", dependencies: [
            models, "TalosUI",
            .product(name: "MarkdownUI", package: "swift-markdown-ui", condition: .when(platforms: [.iOS]))
        ], path: "Sources/Features/Execution"),
        .target(name: "AutomationFeature", dependencies: [models, "TalosUI"], path: "Sources/Features/Automation"),
        .target(name: "ApprovalsFeature", dependencies: [models, "TalosUI"], path: "Sources/Features/Approvals"),
        .target(name: "SubagentsFeature", dependencies: [models, "TalosUI"],
                path: "Sources/Features/Subagents"),
        .target(name: "SessionsFeature", dependencies: [
            models, "TalosUI", "WorkspaceFeature", "AgentsFeature", "SessionStorage", "ProjectsFeature", "ApprovalsFeature", "AutomationFeature",
            "ExecutionFeature", "SubagentsFeature"
        ], path: "Sources/Features/Sessions"),
        .testTarget(name: "IntegrationTests", dependencies: [
            models, sdk, "AutomationFeature", "AccountFeature", "SessionsFeature", "SessionStorage"
        ]),
        .testTarget(name: "FeatureTests", dependencies: [
            models, "TalosUI", "AgentsFeature", "WorkspaceFeature", "AccountFeature", "ProjectsFeature", "AutomationFeature", "ApprovalsFeature", "ExecutionFeature", "SubagentsFeature",
            "SessionsFeature", "SessionStorage"
        ])
    ]
)
