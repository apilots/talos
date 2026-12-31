#if targetEnvironment(simulator)
import Foundation
import TalosModels
import TalosSDK

private enum PluginProbeError: Error {
    case invalidTarget, existingData, unexpectedInstall, unexpectedDefinition, unexpectedState
}

/// Only for the disposable Computer, before the first Session. This tests plugin
/// management, not MCP connectivity. The runner destroys the Computer after capture.
func seedProbePlugin(gateway: GatewayClient, computer: Computer) async throws -> WorkspacePlugin {
    let env = ProcessInfo.processInfo.environment
    guard let run = env["TALOS_IOS_PROBE_RUN"], let runID = UUID(uuidString: run),
          runID.uuidString.lowercased() == run, run != computer.id,
          computer.available, UUID(uuidString: computer.id) != nil,
          computer.id == env["TALOS_IOS_PROBE_NODE"], !computer.name.isEmpty,
          computer.name == env["TALOS_IOS_COMPUTER"] else { throw PluginProbeError.invalidTarget }

    // An explicit nodeId also makes the SDK reject a GatewayClient scoped to another Computer.
    let name = "local-review"
    let existing = try await gateway.api.pluginList(.init(include_disabled: true, nodeId: .value(computer.id)))
    let sessions = try await gateway.recent(cursor: nil)
    guard sessions.sessions.isEmpty, sessions.nextCursor == nil,
          !existing.plugins.contains(where: { $0.metadata.name == name })
    else { throw PluginProbeError.existingData }

    // Web's JSON import accepts a bare HTTP definition. Port zero on the
    // container's loopback has no listening service. No command or credentials.
    let endpoint = "http://127.0.0.1:0/mcp"
    let json = String(decoding: try JSONEncoder().encode(["type": "http", "url": endpoint]), as: UTF8.self)
    let result = try await gateway.api.mcpServerImport(.init(
        conflictPolicy: .reject, enable: .value(true), json: json,
        name: .value(name), nodeId: .value(computer.id)
    ))
    let install = result.install
    guard case .manual = install.source, install.name == name, install.kind == .mcp_server,
          install.enabled, !install.id.isEmpty, !install.plugin_id.isEmpty,
          install.plugin_id == result.plugin.id,
          !existing.plugins.contains(where: { $0.id == install.plugin_id })
    else { throw PluginProbeError.unexpectedInstall }

    func verifyDefinition(enabled: Bool) async throws {
        let current = try await gateway.api.pluginRead(.init(
            nodeId: .value(computer.id), plugin_id: install.plugin_id
        )).plugin
        guard current.id == install.plugin_id,
              case .installed(let active, let id, _, _) = current.status,
              id == install.id, active == enabled,
              case .mcp_server(let definition) = current.definition,
              definition.server.name == name, definition.server.credentials.value == nil,
              case .streamable_http(let headers, let url) = definition.server.transport,
              headers?.isEmpty != false, url == endpoint
        else { throw PluginProbeError.unexpectedDefinition }
    }

    let plugins = try await gateway.plugins()
    guard let entry = plugins.first(where: { $0.id == install.plugin_id }),
          entry.nodeID == computer.id, entry.name == name, entry.kind == .mcp,
          entry.canToggle, entry.enabled == true else { throw PluginProbeError.unexpectedState }
    let detail = try await gateway.plugin(entry)
    guard detail == entry, detail.detail == "MCP · Streamable HTTP" else { throw PluginProbeError.unexpectedState }

    try await verifyDefinition(enabled: true)
    let disabled = try await gateway.setPluginEnabled(false, for: detail)
    guard disabled.enabled == false else { throw PluginProbeError.unexpectedState }
    try await verifyDefinition(enabled: false)
    let enabled = try await gateway.setPluginEnabled(true, for: disabled)
    guard enabled == detail else { throw PluginProbeError.unexpectedState }
    try await verifyDefinition(enabled: true)
    return enabled
}
#endif
