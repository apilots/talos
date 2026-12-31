import TalosModels
import TalosWire

extension GatewayClient {
    public func plugins() async throws -> [WorkspacePlugin] {
        let page = try await workspaceCall {
            try await api.pluginList(.init(include_disabled: true, nodeId: .value(nodeID)))
        }
        var seen = Set<String>()
        let entries = try page.plugins.compactMap { row -> WorkspacePlugin? in
            guard let entry = try installed(row) else { return nil }
            guard seen.insert(entry.id).inserted else { throw ServiceError.invalidResponse }
            return entry
        }
        if entries.isEmpty && !page.warnings.isEmpty { throw ServiceError.unavailable }
        return entries
    }

    public func skills() async throws -> [WorkspacePlugin] {
        let page = try await workspaceCall {
            try await api.skillsList(.init(include_disabled: true, nodeId: .value(nodeID)))
        }
        if page.data.isEmpty && page.errors?.isEmpty == false { throw ServiceError.unavailable }
        var seen = Set<String>()
        return try page.data.map { row in
            guard !row.path.isEmpty, seen.insert(row.path).inserted else { throw ServiceError.invalidResponse }
            return skill(row)
        }
    }

    private func skill(_ row: Wire.SkillSummary, contents: String = "") -> WorkspacePlugin {
        WorkspacePlugin(nodeID: nodeID, userID: userID, id: row.path, kind: .skill,
                        name: row.metadata.value?.display_name.value ?? row.name,
                        summary: row.short_description.value ?? row.description, detail: contents)
    }

    public func plugin(_ entry: WorkspacePlugin) async throws -> WorkspacePlugin {
        guard entry.nodeID == nodeID, entry.userID == userID else { throw ServiceError.forbidden }
        guard !entry.id.isEmpty else { throw ServiceError.invalidRequest }
        if entry.kind == .skill {
            let doc = try await workspaceCall {
                try await api.skillsRead(.init(nodeId: .value(nodeID), selector: .init(path: .value(entry.id)))).document
            }
            guard doc.summary.path == entry.id else { throw ServiceError.invalidResponse }
            return skill(doc.summary, contents: doc.contents)
        }
        let response = try await workspaceCall {
            try await api.pluginRead(.init(nodeId: .value(nodeID), plugin_id: entry.id))
        }
        guard let current = try installed(response.plugin, documents: response.documents),
              current.id == entry.id, current.kind == entry.kind, current.installID == entry.installID else {
            throw ServiceError.invalidResponse
        }
        return current
    }

    public func setPluginEnabled(_ enabled: Bool, for entry: WorkspacePlugin) async throws -> WorkspacePlugin {
        guard entry.canToggle, entry.enabled != enabled, let installID = entry.installID else {
            throw ServiceError.invalidRequest
        }
        // Revalidate the installation and state the user confirmed before writing.
        let current = try await plugin(entry)
        guard current.enabled == entry.enabled, current.name == entry.name else { throw ServiceError.invalidResponse }
        let result = try await workspaceCall {
            if enabled {
                return try await api.pluginEnable(.init(install_id: installID, nodeId: .value(nodeID))).plugin
            }
            return try await api.pluginDisable(.init(install_id: installID, nodeId: .value(nodeID))).plugin
        }
        guard let changed = try installed(result), changed.id == entry.id, changed.installID == installID,
              changed.enabled == enabled else { throw ServiceError.invalidResponse }
        let verified = try await plugin(entry)
        guard verified.enabled == enabled else { throw ServiceError.invalidResponse }
        return verified
    }

    private func installed(_ row: Wire.Plugin, documents: [Wire.PluginDocument] = []) throws -> WorkspacePlugin? {
        let installID: String?
        let enabled: Bool
        switch row.status {
        case .installed(let active, let id, _, _), .update_available(let active, let id, _, _, _):
            guard !id.isEmpty else { throw ServiceError.invalidResponse }
            installID = id
            enabled = active
        case .source_missing(let active, _, _, _):
            installID = nil
            enabled = active
        case .not_installed, .conflict: return nil
        }
        guard !row.id.isEmpty else { throw ServiceError.invalidResponse }
        let kind: WorkspacePlugin.Kind
        let detail: String
        switch (row.kind, row.definition) {
        case (.mcp_server, .mcp_server(let plugin)):
            // Never forward manifests, launch arguments, headers, URLs or credential bindings.
            kind = .mcp
            switch plugin.server.transport {
            case .stdio: detail = "MCP · stdio"
            case .streamable_http: detail = "MCP · Streamable HTTP"
            }
        case (.skill, .skill), (.package, .package), (.feature, .feature):
            kind = .plugin
            detail = documents.first { $0.role != .manifest && $0.media_type == .markdown }?.contents
                ?? row.metadata.description
        default: throw ServiceError.invalidResponse
        }
        return WorkspacePlugin(nodeID: nodeID, userID: userID, id: row.id, kind: kind,
                               name: row.metadata.display_name.value ?? row.metadata.name,
                               summary: row.metadata.short_description.value ?? row.metadata.description,
                               detail: detail, enabled: enabled, installID: installID)
    }
}
