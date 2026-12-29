import TalosModels
import TalosWire

extension GatewayClient: ComputerSettingsServing {
    public func profileUsage() async throws -> ProfileUsage {
        let profile = try await workspaceCall { try await api.profileRead(.init(nodeId: .value(nodeID))) }
        return try ProfileUsage(
            asOf: profile.asOfDate,
            daily: profile.dailyUsage.map { .init(date: $0.date, tokens: $0.usageAvailable ? $0.usage.total_tokens : nil) },
            models: profile.modelUsage.map {
                .init(provider: $0.modelRef.provider, name: $0.modelRef.id,
                      tokens: $0.usageAvailable ? $0.usage.total_tokens : nil)
            },
            cacheReads: profile.usageAvailable ? profile.usage.cache_read_input_tokens.value : nil
        )
    }

    public func workspaceIdentity() async throws -> WorkspaceIdentity {
        let doc = try await workspaceCall {
            try await api.workspaceDocRead(.init(kind: .identity, nodeId: .value(nodeID))).doc
        }
        guard doc.kind == .identity else { throw ServiceError.invalidResponse }
        return WorkspaceIdentity(path: doc.path, content: doc.exists ? doc.content : nil)
    }

    public func sessionMessageSendPolicy() async throws -> SessionMessageSendPolicy {
        // Management rights come from the authenticated directory, never the remote Computer itself.
        guard let token = http.desktopAccessToken else { throw ServiceError.unauthorized }
        let directory = GatewayAPI(transport: HTTPGateway(http: http.scoped(token: token, userID: userID), access: .account))
        let computer = try await workspaceCall { try await directory.computerRead(.init(nodeId: nodeID)) }
        guard computer.nodeId == nodeID, computer.ownerUserId.value == userID else { throw ServiceError.forbidden }
        guard computer.available, computer.status == .enabled else { throw ServiceError.unavailable }
        return try await readFollowUpPolicy()
    }

    // Routing a message only reads the selected Gateway's policy. Settings access
    // and writes still require an owner verified by the account directory.
    func readFollowUpPolicy() async throws -> SessionMessageSendPolicy {
        let response = try await workspaceCall {
            try await api.configGet(.init(nodeId: .value(nodeID), path: .sessionMessageSendPolicy))
        }
        guard case .sessionMessageSendPolicy(let value) = response else { throw ServiceError.invalidResponse }
        return value == .queue ? .queue : .steer
    }

    public func updateMessagePolicy(_ policy: SessionMessageSendPolicy,
                                    replacing previous: SessionMessageSendPolicy) async throws {
        guard try await sessionMessageSendPolicy() == previous else { throw ServiceError.invalidResponse }
        guard policy != previous else { return }
        let value: Wire.SessionMessageSendPolicy = policy == .queue ? .queue : .steer
        let response = try await workspaceCall {
            try await api.configUpdate(.init(nodeId: .value(nodeID), value: .sessionMessageSendPolicy(value: value)))
        }
        guard case .sessionMessageSendPolicy(let accepted) = response, accepted == value,
              try await sessionMessageSendPolicy() == policy else { throw ServiceError.invalidResponse }
    }
}
