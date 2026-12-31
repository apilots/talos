import Foundation
import Observation
import TalosModels

extension AgentReceipt {
    // Cancellation can relabel a handoff as activity without withdrawing its public message.
    package var publicText: String? {
        guard ["handoff", "activity", "reply", "stopped"].contains(kind), let text,
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return text
    }
}

struct TeamPreview: Equatable, Sendable {
    let lastActivity: Date
    let reply: String?
    let activity: TeamActivity
    var pending: Bool { activity == .waiting }

    init(_ snapshot: SessionSnapshot, lastActivity: Date) {
        self.lastActivity = lastActivity
        activity = TeamActivity.live(snapshot).primary(outstanding: !TeamActivity.openRequests(snapshot.agentReceipts).isEmpty, branches: [])
        let latest = snapshot.messages.last { $0.role == .assistant && !$0.text.isEmpty }
        let notice = snapshot.agentReceipts.last { $0.publicText != nil }
        let turns = snapshot.completedTurnIDs + [snapshot.activeTurnID].compactMap { $0 }
        let latestIndex = latest?.turnID.flatMap { turns.lastIndex(of: $0) } ?? -1
        let noticeIndex = notice.flatMap { turns.lastIndex(of: $0.turnID) } ?? -1
        let text = noticeIndex > latestIndex ? notice?.publicText : latest?.text ?? notice?.publicText
        reply = text.map { String($0.prefix(200)) }
    }
}

@MainActor @Observable
package final class TeamStore {
    let service: any AgentTeamServing
    let sessions: any SessionServing
    let computerName: String
    let explain: (Error, String) -> String
    private let isCurrent: () -> Bool
    private(set) var teams: [AgentTeam] = []
    private(set) var members: [String: [AgentMember]] = [:]
    private(set) var previews: [String: TeamPreview] = [:]
    private(set) var loading = false
    private(set) var failure: String?
    private(set) var ready = false
    private(set) var saving = false
    private(set) var editFailure: String?
    private var generation = 0
    private var loadedDetail: AgentTeam?
    private var readingPreviews = false

    package init(service: any AgentTeamServing, sessions: any SessionServing, computerName: String,
                 isCurrent: @escaping () -> Bool, explain: @escaping (Error, String) -> String) {
        self.service = service
        self.sessions = sessions
        self.computerName = computerName
        self.isCurrent = isCurrent
        self.explain = explain
    }

    func setReady(_ value: Bool) {
        guard ready != value else { return }
        ready = value
        generation += 1
        loading = false
        if !value { previews.removeAll() }
        if saving { editFailure = "连接中断，请刷新团队，确认更改是否生效。" }
    }

    var current: Bool { ready && isCurrent() && !Task.isCancelled }
    var canEdit: Bool { current && !loading && !saving && failure == nil }

    func roster(_ team: AgentTeam) -> [AgentMember] {
        members[team.id, default: []].filter { $0.nodeID == team.nodeID }
    }

    func matches(_ team: AgentTeam, query: String) -> [AgentMember] {
        roster(team).filter {
            query.isEmpty || $0.name.localizedCaseInsensitiveContains(query)
                || $0.description.localizedCaseInsensitiveContains(query)
                || $0.providerKind.localizedCaseInsensitiveContains(query)
        }
    }

    func load(detail: AgentTeam? = nil) async {
        guard current, !saving else { return }
        // Decode motion data while the directory request is in flight, before laying out any avatars.
        Task.detached(priority: .userInitiated) { _ = AvatarMotion.shared }
        generation += 1
        let request = generation
        loadedDetail = detail
        readingPreviews = false
        loading = true
        failure = nil
        defer { if request == generation { loading = false } }
        do {
            async let directory = service.agentTeams()
            async let agents = service.agentMembers(teamID: detail?.id)
            let (result, rows) = try await (directory, agents)
            guard current, request == generation else { return }
            teams = result
            let owners = Dictionary(result.map { ($0.id, $0.nodeID) }, uniquingKeysWith: { first, _ in first })
            let scoped = rows.filter { owners[$0.teamID] == $0.nodeID }
            let grouped = Dictionary(grouping: scoped, by: \.teamID)
            if let detail {
                members[detail.id] = grouped[detail.id] ?? []
                if !result.contains(where: { $0.id == detail.id && $0.nodeID == detail.nodeID }) {
                    failure = "找不到这个团队。"
                }
            } else {
                members = grouped
            }
            loading = false
            previews.removeAll()
            readingPreviews = true
            defer { if request == generation { readingPreviews = false } }
            try await summaries(scoped, request: request, includingReplies: detail != nil)
        } catch {
            guard request == generation else { return }
            guard current else { return }
            if let error = error as? ServiceError, error == .unauthorized || error == .forbidden {
                teams.removeAll()
                members.removeAll()
                previews.removeAll()
            }
            failure = explain(error, "暂时无法获取团队。")
        }
    }

    // Both screens share a store during navigation. Only the latest loaded scope may poll.
    func canPoll(detail: AgentTeam?) -> Bool {
        ready && loadedDetail == detail && !loading && !readingPreviews && !saving && failure == nil
            && !pollableMembers(detail: detail).isEmpty
    }

    private func pollableMembers(detail: AgentTeam?) -> [AgentMember] {
        let rows = detail.map(roster) ?? teams.flatMap { roster($0) }
        return rows.filter { $0.enabled && $0.available && $0.conversationSessionID != nil }
    }

    func pollPreviews(detail: AgentTeam?) async {
        var tick = 0
        while current && canPoll(detail: detail) {
            do { try await Task.sleep(for: .seconds(8)) } catch { return }
            tick += 1
            await refreshPreviews(detail: detail, includeIdle: tick.isMultiple(of: 4))
        }
    }

    func refreshPreviews(detail: AgentTeam?, includeIdle: Bool) async {
        guard current, canPoll(detail: detail) else { return }
        let request = generation
        let active = pollableMembers(detail: detail).filter {
            includeIdle || (previews[$0.id]?.activity ?? .idle) != .idle
        }
        guard !active.isEmpty else { return }
        do {
            try await summaries(active, request: request, includingReplies: detail != nil, refresh: true)
        } catch {
            guard current, request == generation else { return }
            if let error = error as? ServiceError, error == .unauthorized || error == .forbidden {
                previews.removeAll()
                failure = explain(error, "暂时无法获取团队。")
            }
        }
    }

    // Read only the server-bound personal conversation. Limit concurrent snapshot requests per Computer.
    private func summaries(_ rows: [AgentMember], request: Int, includingReplies: Bool, refresh: Bool = false) async throws {
        let ordered = rows.filter(\.isLeader) + rows.filter { !$0.isLeader }
        let active = ordered.filter { includingReplies || ($0.enabled && $0.available && $0.conversationSessionID != nil) }
        let prior = previews
        try await withThrowingTaskGroup(of: (String, TeamPreview?).self) { group in
            var iterator = active.makeIterator()
            func enqueue(_ member: AgentMember) {
                let previous = prior[member.id]
                group.addTask { [service, sessions] in
                    do {
                        if includingReplies, !refresh, member.description.isEmpty {
                            do {
                                let profile = try await service.agentMember(agentID: member.id)
                                await self.applyProfile(profile, to: member, request: request)
                            } catch let error as ServiceError where error == .unauthorized || error == .unavailable {
                                throw error
                            } catch {
                                // An unavailable profile must not hide an existing public conversation.
                            }
                        }
                        guard member.enabled, member.available, let sessionID = member.conversationSessionID,
                              await self.accepts(request) else {
                            return (member.id, nil)
                        }
                        let session = try await service.verifyAgentSession(agentID: member.id, sessionID: sessionID)
                        guard let session, session.id == sessionID, includingReplies || session.hasActiveTurn,
                              await self.accepts(request) else { return (member.id, nil) }
                        if !session.hasActiveTurn, previous?.activity == .idle, previous?.lastActivity == session.lastActivity {
                            return (member.id, previous)
                        }
                        let snapshot = try await sessions.snapshot(sessionID: sessionID)
                        return (member.id, TeamPreview(snapshot, lastActivity: session.lastActivity))
                    } catch ServiceError.network {
                        return (member.id, previous)
                    } catch let error as ServiceError where error == .unauthorized || error == .unavailable {
                        throw error
                    } catch {
                        // One inaccessible conversation does not hide the rest of the roster.
                        return (member.id, nil)
                    }
                }
            }
            for _ in 0..<4 { if let member = iterator.next() { enqueue(member) } }
            for try await (id, preview) in group {
                guard request == generation, current else { group.cancelAll(); break }
                previews[id] = preview
                if let member = iterator.next() { enqueue(member) }
            }
        }
    }

    // The directory has activity timestamps, while agent/read owns the description.
    private func applyProfile(_ profile: AgentMember, to row: AgentMember, request: Int) {
        guard accepts(request), profile.id == row.id, profile.teamID == row.teamID,
              profile.nodeID == row.nodeID, profile.userID == row.userID,
              profile.definitionRevision == row.definitionRevision,
              let index = members[row.teamID]?.firstIndex(where: { $0.id == row.id }) else { return }
        members[row.teamID]?[index].description = profile.description
    }

    private func accepts(_ request: Int) -> Bool { request == generation && current }

    func avatarImage(for member: AgentMember) async -> Data? {
        guard current, case let .image(fileID) = member.avatar,
              let files = sessions as? any AttachmentPreviewServing,
              let attachment = try? await files.attachment(fileID: fileID, projectID: nil),
              current, attachment.id == fileID, attachment.userID == member.userID,
              attachment.computerID == member.nodeID, attachment.projectID == nil, attachment.isImage,
              case let .image(data) = try? await files.preview(attachment, projectID: nil),
              current else { return nil }
        return data
    }

    func beginEditing() { editFailure = nil }

    func save<Value>(_ operation: () async throws -> Value) async -> Value? {
        guard canEdit else { return nil }
        generation += 1
        let request = generation
        readingPreviews = false
        saving = true
        editFailure = nil
        defer { saving = false }
        do {
            let result = try await operation()
            guard current, request == generation else { return nil }
            return result
        } catch {
            guard current, request == generation else { return nil }
            editFailure = explain(error, "未能确认更改，请刷新团队后重试。")
            return nil
        }
    }
}
