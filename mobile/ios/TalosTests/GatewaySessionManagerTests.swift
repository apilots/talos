import SessionsFeature
import TalosModels
import TalosSDK
import XCTest
@testable import Talos

private struct ManagementTransport: GatewayTransport {
    let respond: @Sendable (String, GatewayValue) throws -> GatewayValue

    func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
        try respond(method, params)
    }
}

final class GatewaySessionManagerTests: XCTestCase {
    private func manager(_ respond: @escaping @Sendable (String, GatewayValue) throws -> GatewayValue)
        -> GatewaySessionManager {
        GatewaySessionManager(api: .init(transport: ManagementTransport(respond: respond)),
                              userID: "user", nodeID: "mac")
    }

    private static func row(_ id: String) -> Wire.SessionListEntry {
        .init(createdAt: 1000, hasActiveTurn: true, id: id, lastActivity: 2500, messageCount: 1,
              modelSelection: .init(modelRef: .init(id: "model", provider: "fixture")), nodeId: "mac",
              pinned: true, projectId: .value("project"), providerKind: .kernel, sessionKind: .standard,
              sourceProvider: .http, sourceType: .http, title: id, userId: "user")
    }

    private static func info(_ id: String) -> Wire.SessionInfo {
        let row = row(id)
        return .init(createdAt: row.createdAt, id: row.id, lastActivity: row.lastActivity,
                     messageCount: row.messageCount, modelSelection: row.modelSelection,
                     nodeId: row.nodeId, pinned: row.pinned, projectId: row.projectId,
                     providerKind: row.providerKind, sessionKind: row.sessionKind,
                     sourceProvider: row.sourceProvider, sourceType: row.sourceType,
                     title: row.title, userId: row.userId)
    }

    func testSessionFilesUseComputerAndSessionAndFilterOnlyUploads() async throws {
        let service = manager { method, params in
            XCTAssertEqual(params["sessionId"], .string("one"))
            switch method {
            case "session/get":
                XCTAssertEqual(params["passive"], .bool(true))
                return try .encode(Wire.SessionGetResponse(session: Self.info("one")))
            case "file/list":
                XCTAssertEqual(params["attachmentsOnly"], .bool(true))
                return try .encode(Wire.FileListResponse(data: [], nextCursor: .value("more")))
            case "artifact/list":
                XCTAssertNil(params["attachmentsOnly"])
                XCTAssertEqual(params["cursor"], .string("next"))
                return try .encode(Wire.ArtifactListResponse(data: []))
            default:
                throw ServiceError.invalidRequest
            }
        }
        let page = try await service.sessionFiles(.uploads, sessionID: "one", projectID: "project", cursor: nil)
        XCTAssertEqual(page.nextCursor, "more")
        _ = try await service.sessionFiles(.published, sessionID: "one", projectID: "project", cursor: "next")
        do {
            _ = try await service.sessionFiles(.uploads, sessionID: "one", projectID: "other", cursor: nil)
            XCTFail("Unexpected cross-project file access")
        } catch ServiceError.forbidden {}
    }

    func testActionsReadMeasuredUsageFromPassiveSession() async throws {
        let service = manager { method, params in
            XCTAssertEqual(method, "session/get")
            XCTAssertEqual(params["passive"], .bool(true))
            var session = Self.info("one")
            session.usage = .init(
                context: .value(.init(contextWindowTokens: 128000, effectivePromptBudgetTokens: 120000,
                                      measuredAt: 1000, usedTokens: 4200)),
                tokens: .init(input_tokens: 10000, output_tokens: 2000, total_tokens: 12000)
            )
            return try .encode(Wire.SessionGetResponse(session: session))
        }
        let result = try await service.actions(sessionID: "one", projectID: "project")
        XCTAssertEqual(result.contextWindowTokens, 128000)
        XCTAssertEqual(result.contextUsedTokens, 4200)
        XCTAssertEqual(result.sessionTotalTokens, 12000)
    }

    func testIsPinnedReadsPassiveSessionAndValidatesIdentity() async throws {
        for projectID in ["project", nil] as [String?] {
            for pinned in [true, false] {
                let service = manager { method, params in
                    XCTAssertEqual(method, "session/get")
                    XCTAssertEqual(params["sessionId"], .string("one"))
                    XCTAssertEqual(params["passive"], .bool(true))
                    var session = Self.info("one")
                    session.projectId = projectID.map { .value($0) } ?? .absent
                    session.pinned = pinned
                    return try .encode(Wire.SessionGetResponse(session: session))
                }
                let result = try await service.actions(sessionID: "one", projectID: projectID)
                XCTAssertNil(result.sessionTotalTokens)
                XCTAssertNil(result.contextUsedTokens)
                XCTAssertNil(result.contextWindowTokens)
                XCTAssertEqual(result.title, "one")
                XCTAssertEqual(result.pinned, pinned)
                XCTAssertTrue(result.canFork)
            }
        }

        for field in ["userId", "nodeId", "projectId", "nilProject", "unexpectedProject", "id", "boundAgentId", "pinned"] {
            let service = manager { method, params in
                XCTAssertEqual(method, "session/get")
                XCTAssertEqual(params["sessionId"], .string("one"))
                XCTAssertEqual(params["passive"], .bool(true))
                var session = Self.info("one")
                switch field {
                case "userId": session.userId = "other"
                case "nodeId": session.nodeId = "other"
                case "projectId": session.projectId = .value("other")
                case "nilProject": session.projectId = .absent
                case "id": session.id = "other"
                case "boundAgentId": session.boundAgentId = .value("member")
                default: session.pinned = nil
                }
                return try .encode(Wire.SessionGetResponse(session: session))
            }
            do {
                _ = try await service.actions(sessionID: "one", projectID: field == "unexpectedProject" ? nil : "project")
                XCTFail("Unexpected success for \(field)")
            } catch is ServiceError {
                // Invalid session responses must be rejected.
            }
        }
    }

    func testForkAvailabilityAndScope() async throws {
        for variant in ["work", "primary", "agentOptions"] {
            let service = manager { _, _ in
                var row = Self.info("one")
                switch variant {
                case "work": row.sessionKind = .work
                case "primary": row.sessionKind = .primary
                default: row.modelSelection.agentOptions = .value([:])
                }
                return try .encode(Wire.SessionGetResponse(session: row))
            }
            let state = try await service.actions(sessionID: "one", projectID: "project")
            XCTAssertFalse(state.canFork)
        }
        for field in ["success", "owner", "computer", "project", "bound", "same", "kind"] {
            let service = manager { method, params in
                XCTAssertEqual(method, "session/fork")
                XCTAssertEqual(params["sessionId"], .string("one"))
                XCTAssertEqual(params["atTurnId"], .string("turn"))
                XCTAssertEqual(params["requestId"], .string("request"))
                var row = Self.info("two")
                switch field {
                case "owner": row.userId = "other"
                case "computer": row.nodeId = "other"
                case "project": row.projectId = .absent
                case "bound": row.boundAgentId = .value("other")
                case "same": row.id = "one"
                case "kind": row.sessionKind = .work
                default: break
                }
                return try .encode(row)
            }
            do {
                let branch = try await service.fork(sessionID: "one", projectID: "project", turnID: "turn", requestID: "request")
                XCTAssertEqual(field, "success")
                XCTAssertEqual(branch, "two")
            } catch is ServiceError {
                XCTAssertNotEqual(field, "success")
            }
        }
    }

    func testPinnedProjectFollowsCursorAndExcludesBoundSessions() async throws {
        let service = manager { method, params in
            XCTAssertEqual(method, "session/list")
            XCTAssertEqual(params["nodeId"], .string("mac"))
            XCTAssertEqual(params["pinned"], .bool(true))
            XCTAssertEqual(params["projectId"], .string("project"))
            if params["after"] == nil {
                var bound = Self.row("agent")
                bound.boundAgentId = .value("member")
                return try .encode(Wire.SessionListResponse(nextCursor: .value("next"),
                                                            sessions: [Self.row("one"), bound]))
            }
            XCTAssertEqual(params["after"], .string("next"))
            return try .encode(Wire.SessionListResponse(sessions: [Self.row("one"), Self.row("two")]))
        }
        let rows = try await service.pinnedSessions(projectID: "project")
        XCTAssertEqual(rows.map(\.id), ["one", "two"])
        XCTAssertEqual(rows.first?.lastActivity.timeIntervalSince1970, 2.5)
        XCTAssertEqual(rows.first?.projectID, "project")
        XCTAssertEqual(rows.first?.hasActiveTurn, true)
    }

    func testPinnedRejectsWrongOwnerOrProjectAndRepeatedCursor() async throws {
        for field in ["nodeId", "userId", "projectId", "cursor"] {
            let service = manager { _, _ in
                var row = Self.row("one")
                if field == "nodeId" { row.nodeId = "other" }
                if field == "userId" { row.userId = "other" }
                if field == "projectId" { row.projectId = .value("other") }
                return try .encode(Wire.SessionListResponse(nextCursor: .value("same"), sessions: [row]))
            }
            do {
                _ = try await service.pinnedSessions(projectID: "project")
                XCTFail("Unexpected success for \(field)")
            } catch let error as ServiceError {
                XCTAssertEqual(error, field == "cursor" ? .invalidResponse : .forbidden)
            }
        }
    }

    func testRenamePatchesOnlyTitleAndVerifiesAcknowledgement() async throws {
        for field in ["success", "owner", "computer", "project", "bound", "id", "title"] {
            let service = manager { method, params in
                var row = Self.info("one")
                if method == "session/get" {
                    XCTAssertEqual(params["passive"], .bool(true))
                    return try .encode(Wire.SessionGetResponse(session: row))
                }
                XCTAssertEqual(method, "session/patch")
                XCTAssertEqual(params, .object(["sessionId": .string("one"), "title": .string("Review 📝")]))
                row.title = "Review 📝"
                switch field {
                case "owner": row.userId = "other"
                case "computer": row.nodeId = "other"
                case "project": row.projectId = .absent
                case "bound": row.boundAgentId = .value("agent")
                case "id": row.id = "other"
                case "title": row.title = "old"
                default: break
                }
                return try .encode(Wire.SessionUpdateResponse(session: row))
            }
            do {
                let title = try await service.renameSession(" Review 📝 ", sessionID: "one", projectID: "project")
                XCTAssertEqual(title, "Review 📝")
                XCTAssertEqual(field, "success")
            } catch let error as ServiceError {
                XCTAssertNotEqual(field, "success")
                XCTAssertEqual(error, ["title", "id"].contains(field) ? .invalidResponse : .forbidden)
            }
        }
    }

    func testRenameRejectsInvalidTitlesAndWrongProjectBeforePatch() async throws {
        let service = manager { method, _ in
            XCTAssertEqual(method, "session/get")
            return try .encode(Wire.SessionGetResponse(session: Self.info("one")))
        }
        for name in ["  ", " Untitled Session ", "New"] {
            do {
                _ = try await service.renameSession(name, sessionID: "one", projectID: nil)
                XCTFail("Unexpected rename")
            } catch let error as ServiceError {
                XCTAssertEqual(error, name == "New" ? .forbidden : .invalidRequest)
            }
        }
    }

    func testPinAndDeleteRequireMatchingAcknowledgement() async throws {
        for accepted in [true, false] {
            let service = manager { method, params in
                XCTAssertEqual(params["sessionId"], .string("one"))
                if method == "session/delete" { return .object(["success": .bool(accepted)]) }
                XCTAssertEqual(method, "session/patch")
                let pinned = try XCTUnwrap(params["pinned"]).decode(Bool.self)
                var row = Self.row("one")
                row.pinned = accepted ? pinned : !pinned
                return try .object(["session": .encode(row)])
            }
            for pinned in [true, false] {
                do {
                    try await service.setPinned(pinned, sessionID: "one")
                    XCTAssertTrue(accepted)
                } catch let error as ServiceError {
                    XCTAssertFalse(accepted)
                    XCTAssertEqual(error, .invalidResponse)
                }
            }
            do {
                try await service.deleteSession(sessionID: "one")
                XCTAssertTrue(accepted)
            } catch let error as ServiceError {
                XCTAssertFalse(accepted)
                XCTAssertEqual(error, .invalidResponse)
            }
        }
    }
}

extension GatewaySessionManagerTests {
    func testContextCommandsStayOnVerifiedSession() async throws {
        for action in [SessionsFeature.SessionContextAction.clear, .compact] {
            let service = manager { method, params in
                XCTAssertEqual(params["sessionId"], .string("chat"))
                if method == "session/get" {
                    XCTAssertEqual(params["passive"], .bool(true))
                    return try .encode(Wire.SessionGetResponse(session: Self.info("chat")))
                }
                XCTAssertEqual(method, action == .clear ? "session/clear" : "session/compact")
                return try .encode(Wire.SessionGetResponse(session: Self.info("chat")))
            }
            try await service.changeContext(action, sessionID: "chat", projectID: "project")
            do {
                try await service.changeContext(action, sessionID: "chat", projectID: "other")
                XCTFail("Unexpected context mutation outside project")
            } catch ServiceError.forbidden {}
        }
    }
}

extension GatewaySessionManagerTests {
    func testComposerSuggestionsAndEnabledPluginList() async throws {
        let api = GatewayAPI(transport: ManagementTransport { method, params in
            switch method {
            case "skills/suggest":
                XCTAssertEqual(params["query"], .string("bro"))
                XCTAssertEqual(params["limit"], .integer(8))
                let skill = Wire.SkillSuggestion(description: "Long", metadata: .value(.init(display_name: .value("Browser"))),
                                                 name: "browser", path: "a", root: "r", scope: .plugin,
                                                 short_description: .value("Short"))
                return try .encode(Wire.SkillsSuggestResponse(data: [skill]))
            case "skills/list":
                XCTAssertEqual(params["include_disabled"], .bool(false))
                func row(_ name: String, _ scope: Wire.SkillScope, enabled: Bool = true) -> Wire.SkillSummary {
                    .init(description: name, enabled: enabled, name: name, path: name, read_only: false,
                          root: "r", scope: scope)
                }
                return try .encode(Wire.SkillsListResponse(data: [
                    row("hidden", .plugin, enabled: false), row("goal", .system), row("browser", .plugin)
                ]))
            default: throw ServiceError.invalidRequest
            }
        })
        let matches = try await api.composerSkills(query: "bro")
        XCTAssertEqual(matches, [ComposerSkill(name: "browser", displayName: "Browser", summary: "Short", scope: "plugin")])
        let plugins = try await api.composerPluginSkills()
        XCTAssertEqual(plugins.map(\.name), ["browser"])
    }
}
