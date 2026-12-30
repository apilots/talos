import TalosModels

/// Keep the source member on the leading side even when the peer spoke first.
struct ExchangeLine: Identifiable, Equatable {
    let id: Int
    let fromPeer: Bool
    let startsGroup: Bool
    let text: String

    static func transcript(_ messages: [AgentExchangeMessage], source: String, peer: String) -> [Self] {
        var previous: String?
        var lines: [Self] = []
        for message in messages where message.connects(source, with: peer) {
            lines.append(Self(id: lines.count, fromPeer: message.sender == peer,
                              startsGroup: previous != message.sender, text: message.text))
            previous = message.sender
        }
        return lines
    }
}

#if os(iOS)
import AgentsFeature
import ExecutionFeature
import SwiftUI
import TalosUI

struct TeamChatExchange: View {
    let context: TeamChatContext
    let sessionID: String
    let contact: TeamContact
    @Environment(\.sessionReady) private var ready
    @State private var lines: [ExchangeLine]?
    @State private var failure: String?
    @State private var revision = 0

    var body: some View {
        let peer = context.peers.first { $0.id == contact.peer }
        TeamExchangePage(source: context.member, peer: peer, peerID: contact.peer,
                         team: context.team.name, computer: context.scope.computerName,
                         date: contact.receipt.occurredAt, lines: lines, failure: failure,
                         retry: { revision += 1 }) { member in
            TeamChatView(context: context.selecting(member))
        }
        .task(id: ready ? revision : nil) {
            guard ready, let service = context.service else { return }
            failure = nil
            do {
                let values = try await service.agentExchange(sessionID: sessionID, requestID: contact.receipt.requestID)
                guard !Task.isCancelled, context.scope.drafts.isCurrent else { return }
                lines = ExchangeLine.transcript(values, source: context.member.id, peer: contact.peer)
            } catch {
                guard !Task.isCancelled, context.scope.drafts.isCurrent else { return }
                failure = context.scope.explain(error, fallback: "无法读取协作消息，请重试。")
            }
        }
        .refreshable { revision += 1 }
    }
}

struct TeamExchangePage<Destination: View>: View {
    let source: AgentMember
    let peer: AgentMember?
    let peerID: String
    let team: String
    let computer: String
    let date: Date?
    let lines: [ExchangeLine]?
    var failure: String?
    let retry: () -> Void
    @ViewBuilder let destination: (AgentMember) -> Destination
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                if typeSize.isAccessibilitySize { origin }
                if let failure {
                    Button(LocalizedStringKey(failure), action: retry).frame(minHeight: 44)
                } else if let lines {
                    if lines.isEmpty {
                        Text("暂无协作消息。").foregroundStyle(TalosPalette.muted)
                    } else if let date {
                        HStack(spacing: 5) {
                            if Calendar.current.isDateInToday(date) { Text("今天") }
                            else { Text(date, style: .date) }
                            Text(date, style: .time)
                        }
                        .font(.caption).foregroundStyle(TalosPalette.muted)
                    }
                    ForEach(lines) { line in
                        ExchangeBubble(line: line, member: line.fromPeer ? peer : source, peerID: peerID)
                            .padding(.top, line.startsGroup ? 22 : 5)
                    }
                } else { ProgressView() }
            }
            .padding(.horizontal, 16).padding(.vertical, 20)
        }
        .navigationTitle("协作消息")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if !typeSize.isAccessibilitySize {
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 2) {
                        Text("协作消息").font(.headline)
                        origin.lineLimit(1).truncationMode(.middle)
                    }
                }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let peer {
                NavigationLink { destination(peer) } label: {
                    Label("与 \(peer.name) 单独对话", systemImage: "message")
                        .font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.ink)
                        .padding(.horizontal, 18).padding(.vertical, 10).frame(minHeight: 46)
                        .background(TalosPalette.panel, in: Capsule())
                        .overlay(Capsule().strokeBorder(TalosPalette.line, lineWidth: 0.75))
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("team.chat.direct.\(peer.id)")
                .padding(.horizontal, 18).padding(.vertical, 10)
                .frame(maxWidth: .infinity).background(TalosPalette.base)
            }
        }
        .background(TalosPalette.base)
    }

    private var origin: some View {
        Text(verbatim: team + " · " + computer)
            .font(.caption).foregroundStyle(TalosPalette.muted)
    }
}

private struct ExchangeBubble: View {
    let line: ExchangeLine
    let member: AgentMember?
    let peerID: String
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let trailing = line.fromPeer
        let name = member?.name ?? peerID
        let inset: CGFloat = typeSize.isAccessibilitySize ? 12 : 38
        HStack(alignment: .top, spacing: 9) {
            if !trailing { avatar }
            VStack(alignment: trailing ? .trailing : .leading, spacing: 6) {
                if line.startsGroup {
                    Text(verbatim: name).font(.subheadline.weight(.semibold))
                        .foregroundStyle(TalosPalette.dim).padding(.horizontal, 3)
                }
                AssistantMarkdown(line.text).equatable()
                    .padding(.horizontal, 14).padding(.vertical, 11)
                    .background(trailing ? TalosPalette.light : TalosPalette.panel,
                                in: UnevenRoundedRectangle(topLeadingRadius: trailing ? 19 : 5,
                                                           bottomLeadingRadius: 19, bottomTrailingRadius: 19,
                                                           topTrailingRadius: trailing ? 5 : 19))
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel(Text(verbatim: name))
            .accessibilityValue(Text(verbatim: line.text))
            .accessibilityIdentifier("team.chat.message.\(line.id)")
            if trailing { avatar }
        }
        .frame(maxWidth: .infinity, alignment: trailing ? .trailing : .leading)
        .padding(trailing ? .leading : .trailing, inset)
    }

    private var avatar: some View {
        Group {
            if !line.startsGroup { Color.clear }
            else if let member { TeamAvatar(member: member, size: 40, live: .idle, interactive: true) }
            else { Image(systemName: "person.crop.circle.fill").font(.title).foregroundStyle(TalosPalette.muted) }
        }
        .frame(width: 44, height: 44)
    }
}
#endif
