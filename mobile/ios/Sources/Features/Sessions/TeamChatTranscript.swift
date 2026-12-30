import AgentsFeature
import ExecutionFeature
import Foundation
import TalosModels

struct TeamContact: Identifiable, Equatable {
    let receipt: AgentReceipt
    let peer: String
    var id: String { "\(receipt.requestID.utf8.count):\(receipt.requestID):\(peer)" }

    static func contacts(_ receipts: [AgentReceipt], member: String) -> [Self] {
        var seen = Set<String>()
        return receipts.flatMap { receipt -> [Self] in
            guard ["activity", "handoff"].contains(receipt.kind), !receipt.requestID.isEmpty else { return [] }
            return receipt.agentIDs.compactMap { id in
                let contact = Self(receipt: receipt, peer: id)
                guard id != member, !id.isEmpty, seen.insert(contact.id).inserted else { return nil }
                return contact
            }
        }
    }
}

enum TeamChatItem: Identifiable {
    case item(TurnActivityRow)
    case contact(TeamContact)
    case file(String)
    case status(String, TeamTurnStatus)

    var id: String {
        switch self {
        case .item(let item): item.id
        case .contact(let contact): "contact:" + contact.id
        case .file(let id): "file:" + id
        case .status(let turn, _): "status:" + turn
        }
    }

    static func replyStarts(_ items: [Self]) -> Set<String> {
        TranscriptItem.replyStarts(items.flatMap { row -> [TranscriptItem] in
            switch row {
            case .item(.item(let item)): [item]
            case .item(.activity(let activity)): activity.items
            case .contact, .file, .status: []
            }
        })
    }

    static func ordered(_ snapshot: SessionSnapshot, member: String) -> [Self] {
        let completed = Set(snapshot.completedTurnIDs)
        let messages = Dictionary(grouping: snapshot.messages, by: \.turnID)
        let receipts = Dictionary(grouping: snapshot.agentReceipts, by: \.turnID)
        // Team failures have a dedicated localized row below the transcript.
        let transcript = TranscriptItem.ordered(snapshot).filter { item in
            if case .message(let message) = item, let turn = message.turnID,
               completed.contains(turn), message.parts == [.turnFailed] { return false }
            return true
        }
        let items = TurnActivityRow.rows(transcript, snapshot: snapshot)
        var grouped = Dictionary(grouping: items, by: \.turnID)
        let contacts = TeamContact.contacts(snapshot.agentReceipts, member: member)
        var links = Dictionary(grouping: contacts, by: { $0.receipt.turnID })
        var seen = Set<String>()
        var result: [Self] = []
        let turns = snapshot.completedTurnIDs + [snapshot.activeTurnID].compactMap { $0 } + snapshot.agentReceipts.map(\.turnID)
        var visited = Set<String>()
        for turn in turns where visited.insert(turn).inserted {
            result += (grouped.removeValue(forKey: turn) ?? []).map(Self.item)
            let contacts = links.removeValue(forKey: turn) ?? []
            let outcomes = receipts[turn] ?? []
            var rows = messages[turn] ?? []
            // Match within one turn. The later Work return may use the same request and text.
            for receipt in outcomes {
                guard let text = receipt.publicText else { continue }
                let id = SessionMessage.projectedID(turnID: turn, messageID: receipt.messageID ?? "receipt:" + receipt.id)
                guard !rows.contains(where: {
                    $0.id == id || (receipt.messageID == nil && $0.role == .assistant && !$0.isCommentary && $0.text == text)
                }) else { continue }
                let answer = SessionMessage(id: id, role: .assistant, text: text, turnID: turn,
                                            isFinalAnswer: true, isLastFinalAnswer: true, completedAt: receipt.occurredAt)
                rows.append(answer)
                result.append(.item(.item(.message(answer))))
            }
            if completed.contains(turn) {
                if let status = TeamTurnStatus.result(messages: rows, receipts: outcomes,
                                                      failure: snapshot.turnFailures[turn], hasContact: !contacts.isEmpty) {
                    result.append(.status(turn, status))
                }
            }
            result += contacts.map(Self.contact)
            let files = outcomes.filter { $0.kind != "failed" }.flatMap(\.fileIDs)
            for file in FilePreviewTarget.unique(files) where seen.insert(file.id).inserted {
                result.append(.file(file.id))
            }
        }
        if !grouped.isEmpty {
            for item in items {
                if grouped[item.turnID] != nil { result.append(.item(item)) }
            }
        }
        return result
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

@MainActor
struct TeamChatTranscript: View {
    let context: TeamChatContext
    let store: ConversationStore
    let snapshot: SessionSnapshot
    @Binding var preview: FilePreviewTarget?
    @Environment(\.locale) private var locale

    var body: some View {
        if snapshot.olderCursor != nil {
            Button(LocalizedStringKey(store.historyFailure ?? "加载更早的消息")) {
                Task { await store.loadOlder() }
            }.disabled(store.loadingHistory).font(.footnote)
        }
        let items = TeamChatItem.ordered(snapshot, member: context.member.id)
        if items.isEmpty && snapshot.activeTurnID == nil && store.outgoingText == nil {
            VStack(spacing: 10) {
                TeamMemberLabel(member: context.member, historical: true)
                Text(verbatim: context.member.description).foregroundStyle(TalosPalette.dim).font(.subheadline)
            }.frame(maxWidth: .infinity).padding(.top, 46)
        }
        let starts = TeamChatItem.replyStarts(items)
        ForEach(items) { item in
            // A single root per row lets LazyVStack skip off-screen Markdown.
            VStack(alignment: .leading, spacing: 0) {
                row(item, startsReply: starts.contains(item.id))
            }
        }
    }

    @ViewBuilder private func row(_ item: TeamChatItem, startsReply: Bool) -> some View {
        switch item {
        case .item(.item(let value)):
            transcriptItem(value, startsReply: startsReply)
        case .item(.activity(let activity)):
            VStack(alignment: .leading, spacing: 2) {
                if startsReply { authorLabel }
                TurnActivityView(activity: activity, paused: store.processPaused) { value in
                    transcriptItem(value, startsReply: false, grouped: true)
                }
            }
        case .contact(let contact):
            if let id = store.sessionID {
                TeamContactLink(context: context, sessionID: id, contact: contact)
            }
        case .status(let turn, let status):
            VStack(alignment: .leading, spacing: 4) {
                Text(LocalizedStringKey(status.explanation))
                    .font(.subheadline).foregroundStyle(TalosPalette.dim)
                if status.allowsEditing, context.member.enabled, context.member.available,
                   store.teamQuestion(turnID: turn) != nil {
                    Button("重新编辑问题") {
                        if let text = store.teamQuestion(turnID: turn) { store.setText(text) }
                    }
                    .font(.footnote.weight(.medium)).frame(minHeight: 44)
                    .accessibilityIdentifier("team.chat.editQuestion")
                }
            }
        case .file(let id):
            Button { preview = FilePreviewTarget(id: id) } label: {
                Label("查看文件", systemImage: "doc")
            }
        }
    }

    private var authorLabel: some View {
        HStack(spacing: 7) {
            TeamAvatar(member: context.member, size: 24, historical: true)
            Text(verbatim: context.member.name).font(.subheadline.weight(.semibold))
                .foregroundStyle(TalosPalette.ink).lineLimit(1)
        }
    }

    @ViewBuilder private func transcriptItem(_ item: TranscriptItem, startsReply: Bool, grouped: Bool = false) -> some View {
        switch item {
        case .message(let message):
            if message.role == .user {
                UserMessageView(message: message, store: store, preview: $preview)
            } else if message.role == .subagentReport {
                SubagentReportRow(text: message.displayText(locale: locale))
            } else if message.role == .assistant {
                VStack(alignment: .leading, spacing: 5) {
                    if startsReply { authorLabel }
                    AssistantMarkdown(message.displayText(locale: locale)).equatable()
                    if message.showsAnswerActions(in: snapshot) { ReplyFooter(message: message, team: true) }
                }
            } else {
                Text(verbatim: message.displayText(locale: locale)).font(.footnote).foregroundStyle(.secondary)
            }
        case .execution(let execution):
            VStack(alignment: .leading, spacing: 3) {
                if startsReply { authorLabel }
                ExecutionView(execution: execution,
                              latest: execution.turnID == (snapshot.activeTurnID ?? snapshot.completedTurnIDs.last),
                              grouped: grouped)
            }
        }
    }
}

struct TeamContactLink: View {
    let context: TeamChatContext
    let sessionID: String
    let contact: TeamContact

    var body: some View {
        NavigationLink {
            TeamChatExchange(context: context, sessionID: sessionID, contact: contact)
        } label: {
            HStack(spacing: 7) {
                Text(verbatim: context.member.name)
                Image(systemName: contact.receipt.kind == "handoff" ? "arrow.right" : "arrow.left.arrow.right")
                Text(verbatim: context.name(contact.peer))
                if let date = contact.receipt.occurredAt { Text(date, style: .time).monospacedDigit() }
                Image(systemName: "chevron.forward").font(.caption2)
            }
            .font(.footnote).foregroundStyle(TalosPalette.dim)
            .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
        }
        .accessibilityIdentifier("team.chat.exchange.\(contact.receipt.requestID).\(contact.peer)")
    }
}
#endif
