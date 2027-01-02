import TalosModels
import TalosWire

extension GatewayClient: AgentPrimaryServing, SessionCatalogServing {
    public func sessionCatalog(provider: String, refresh: Bool) async throws -> SessionCatalog {
        try await sessionCatalog(provider: provider, refresh: refresh, prewarm: nil)
    }

    public func sessionCatalog(provider: String, refresh: Bool, prewarm: String?) async throws -> SessionCatalog {
        guard !nodeID.isEmpty, let kind = Wire.AgentProviderKind(rawValue: provider) else {
            throw ServiceError.invalidRequest
        }
        let hint: GatewayField<Wire.ModelPrewarmIntent> = prewarm
            .flatMap(Wire.ModelPrewarmIntent.init(rawValue:))
            .map(GatewayField.value) ?? .absent
        do {
            let client = HTTPGateway(http: catalogHTTP(provider), access: .computer)
            let catalog = try await GatewayAPI(transport: client).modelList(.init(
                nodeId: .value(nodeID), prewarm: hint, providerKind: .value(kind), refresh: refresh ? true : nil
            ))
            return try projectCatalog(catalog)
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    public func leaveDraftPrewarm() async {
        guard !nodeID.isEmpty else { return }
        let client = HTTPGateway(http: http, access: .computer)
        _ = try? await GatewayAPI(transport: client).modelList(.init(
            nodeId: .value(nodeID), prewarm: .value(.leave)
        ))
    }

    func catalogHTTP(_ provider: String) -> HTTPClient {
        var client = http
        client.externalModelCatalog = provider != "kernel"
        return client
    }

    public func sessionPreferences(sessionID: String, provider: String, refresh: Bool) async throws -> SessionPreferences {
        try await preferences(sessionID: sessionID, provider: provider, agentID: nil, refresh: refresh)
    }

    public func agentPreferences(sessionID: String, provider: String, agentID: String, refresh: Bool) async throws -> SessionPreferences {
        guard !agentID.isEmpty else { throw ServiceError.invalidRequest }
        return try await preferences(sessionID: sessionID, provider: provider, agentID: agentID, allowReservation: true, refresh: refresh)
    }

    private func preferences(sessionID: String, provider: String, agentID: String?,
                             allowReservation: Bool = false, refresh: Bool = false) async throws -> SessionPreferences {
        guard !sessionID.isEmpty, !nodeID.isEmpty, !userID.isEmpty else { throw ServiceError.invalidRequest }
        let row: Wire.SessionInfo
        do {
            row = try await agentCall { try await api.sessionGet(.init(sessionId: sessionID)).session }
        } catch let error as ServiceError {
            guard allowReservation, let agentID,
                  error == .server(code: "sessionNotFound") || error == .server(code: "resourceNotFound")
            else { throw error }
            return try await reservedPreferences(sessionID: sessionID, provider: provider, agentID: agentID, refresh: refresh)
        }
        try checkSession(row, sessionID: sessionID, provider: provider, agentID: agentID)
        let catalog: SessionCatalog
        if let agentID {
            catalog = try projectCatalog(await agentModelList(agentID: agentID, refresh: refresh))
        } else {
            catalog = try await sessionCatalog(provider: provider, refresh: refresh)
        }
        return projectPreferences(row, models: catalog.choices, modes: catalog.permissionModes,
                                  defaultMode: catalog.defaultMode, fallbackKinds: catalog.fallbackKinds(for: row.modelSelection.modelRef.id))
    }

    /// First contact inherits the member's model, then the Agent catalog default. No overrides are sent.
    private func reservedPreferences(sessionID: String, provider: String, agentID: String, refresh: Bool) async throws -> SessionPreferences {
        let info = try await agentInfo(agentID)
        let member = try projectInfo(info, id: agentID)
        guard member.enabled, member.available, member.providerKind == provider,
              member.conversationSessionID == sessionID else { throw ServiceError.forbidden }
        let list = try await agentModelList(agentID: agentID, refresh: refresh)
        let catalog = try projectCatalog(list)
        let selection = info.summary.metadata.value?.modelSelection.value ?? list.defaultModelSelection
        let ref = selection.modelRef
        let selected = catalog.choices.first { $0.model.provider == ref.provider && $0.model.modelID == ref.id }?.model
            ?? SessionModel(provider: ref.provider, modelID: ref.id, name: ref.id,
                            providerManaged: selection.agentOptions.value != nil,
                            attachmentKinds: catalog.fallbackKinds(for: ref.id))
        return SessionPreferences(userID: userID, nodeID: nodeID, sessionID: sessionID, title: member.name,
                                  provider: provider, models: [], selected: selected,
                                  effort: selection.reasoningEffort.value?.rawValue, permissionModes: [],
                                  defaultMode: catalog.defaultMode, overrideMode: nil, boundAgentID: agentID)
    }

    public func updateSessionPreferences(_ change: SessionPreferenceChange, expected: SessionPreferences,
                                         confirmedAccess: Bool) async throws -> SessionPreferences {
        guard expected.nodeID == nodeID, expected.userID == userID else { throw ServiceError.forbidden }
        let request = try Self.preferencePatch(change, expected: expected, confirmedAccess: confirmedAccess)
        let id = expected.sessionID
        do {
            let fresh = try await preferences(sessionID: id, provider: expected.provider, agentID: expected.boundAgentID)
            guard fresh == expected else { throw ServiceError.invalidRequest }
            let state = try await api.sessionActiveTurn(.init(sessionId: id))
            guard state.activeTurn.value == nil else { throw ServiceError.invalidRequest }
            try Task.checkCancellation()
            let row = try await api.sessionPatch(request).session
            try checkSession(row, sessionID: id, provider: expected.provider, agentID: expected.boundAgentID)
            return projectPreferences(row, models: fresh.models, modes: fresh.permissionModes,
                                      defaultMode: fresh.defaultMode, fallbackKinds: fresh.selected.attachmentKinds)
        } catch let error as GatewayAPIError {
            throw error.serviceError
        }
    }

    private func checkSession(_ row: Wire.SessionInfo, sessionID: String, provider: String, agentID: String?) throws {
        guard row.id == sessionID else { throw ServiceError.invalidResponse }
        guard row.userId == userID, row.nodeId == nodeID, row.boundAgentId.value == agentID,
              agentID == nil || (row.sessionKind == .primary && row.projectId.value == nil),
              row.providerKind.rawValue == provider else { throw ServiceError.forbidden }
    }

    func projectCatalog(_ catalog: Wire.ModelListResponse) throws -> SessionCatalog {
        let managed = catalog.defaultModelSelection.agentOptions.value != nil
        let agentKinds = catalog.agentInput.map { attachmentKinds($0.map(\.rawValue)) }
        let choices = catalog.models.compactMap { info -> SessionModelChoice? in
            guard !info.id.isEmpty, !info.provider.isEmpty else { return nil }
            let caps = info.selection_capabilities
            let control = caps?.reasoning ?? Wire.ReasoningControl.none
            let efforts: [String] = switch control {
            case .none: []
            case .toggle: info.reasoning_effort.map { [$0.rawValue] } ?? []
            case .effort: caps?.reasoning_efforts.map(\.rawValue) ?? []
            }
            let reset: SessionModelChoice.Reset = switch info.reasoning_reset.value {
            case .required: .required
            case .inherit: .inherit
            default: .off
            }
            let label = info.name.flatMap { $0.isEmpty ? nil : $0 } ?? info.id
            let model = SessionModel(provider: info.provider, modelID: info.id, name: label, efforts: efforts,
                                     defaultEffort: control == .none ? nil : caps?.default_reasoning_effort.value?.rawValue,
                                     providerManaged: managed,
                                     attachmentKinds: agentKinds ?? attachmentKinds(info.input?.map(\.rawValue)))
            return SessionModelChoice(model: model, toggle: control == .toggle, reset: reset)
        }
        guard Set(choices.map(\.id)).count == choices.count else { throw ServiceError.invalidResponse }
        let modes = (catalog.permissionModes ?? []).compactMap { SessionPermissionMode(rawValue: $0.rawValue) }
        // SessionInfo.configuredDefaultMode can be stale. Only model/list supplies the live default.
        let defaultMode = catalog.defaultPermissionMode.value.flatMap { SessionPermissionMode(rawValue: $0.rawValue) }
        let ref = catalog.defaultModelSelection.modelRef
        let defaults = choices.first { $0.model.provider == ref.provider && $0.model.modelID == ref.id }
        return SessionCatalog(choices: choices, permissionModes: modes, defaultMode: defaultMode,
                              defaultAttachmentKinds: agentKinds ?? defaults?.model.attachmentKinds ?? [],
                              agentAttachmentKinds: agentKinds)
    }

    private func projectPreferences(_ row: Wire.SessionInfo, models: [SessionModelChoice],
                                    modes: [SessionPermissionMode], defaultMode: SessionPermissionMode?,
                                    fallbackKinds: [String]) -> SessionPreferences {
        let ref = row.modelSelection.modelRef
        let current = models.first { $0.model.modelID == ref.id && $0.model.provider == ref.provider }?.model
            ?? SessionModel(provider: ref.provider, modelID: ref.id, name: ref.id,
                            providerManaged: row.modelSelection.agentOptions.value != nil, attachmentKinds: fallbackKinds)
        return SessionPreferences(userID: userID, nodeID: nodeID, sessionID: row.id, title: row.title,
                                  provider: row.providerKind.rawValue, models: models, selected: current,
                                  effort: row.modelSelection.reasoningEffort.value?.rawValue, permissionModes: modes,
                                  defaultMode: defaultMode,
                                  overrideMode: row.effectiveMode.value.flatMap { .init(rawValue: $0.rawValue) },
                                  boundAgentID: row.boundAgentId.value)
    }

    static func preferencePatch(_ change: SessionPreferenceChange, expected: SessionPreferences,
                                confirmedAccess: Bool) throws -> Wire.SessionPatchRequest {
        guard confirmedAccess || !expected.requiresConfirmation(change) else { throw ServiceError.invalidRequest }
        var patch = Wire.SessionPatchRequest(conf: .null, currentDirectory: .null, sessionId: expected.sessionID)
        switch change {
        case .permission(let mode):
            guard expected.boundAgentID == nil, !expected.permissionModes.isEmpty else { throw ServiceError.invalidRequest }
            if let mode {
                guard expected.permissionModes.contains(mode), let wire = Wire.UserPermissionMode(rawValue: mode.rawValue)
                else { throw ServiceError.invalidRequest }
                patch.conf = .value(.init(modelSelection: .null, userPermissionMode: .value(wire)))
            } else {
                guard expected.defaultMode != nil else { throw ServiceError.invalidRequest }
                patch.resetPermissionMode = true
            }
        case .model(let id, let effort):
            guard let choice = expected.models.first(where: { $0.id == id }) else { throw ServiceError.invalidRequest }
            let model = choice.model
            var reasoning: GatewayField<Wire.ReasoningEffort> = .null
            if let effort {
                guard model.efforts.contains(effort) || effort == model.defaultEffort,
                      let wire = Wire.ReasoningEffort(rawValue: effort) else { throw ServiceError.invalidRequest }
                reasoning = .value(wire)
            } else if choice.reset == .required {
                throw ServiceError.invalidRequest
            }
            let selection = Wire.ModelSelection(agentOptions: model.providerManaged ? .value([:]) : .absent,
                                                modelRef: .init(id: model.modelID, provider: model.provider),
                                                reasoningEffort: reasoning)
            patch.conf = .value(.init(modelSelection: .value(selection), userPermissionMode: .null))
        }
        return patch
    }
}

extension SessionCatalog {
    func fallbackKinds(for modelID: String) -> [String] {
        agentAttachmentKinds ?? (modelID.isEmpty ? defaultAttachmentKinds : [])
    }
}

func attachmentKinds(_ input: [String]?) -> [String] {
    (input ?? []).filter { $0 == "image" || $0 == "file" }
}
