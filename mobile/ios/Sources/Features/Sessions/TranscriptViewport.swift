#if os(iOS)
import SwiftUI
import TalosUI
import TalosModels

/// Keep the first layout small while history starts loading. Mount the editor
/// and its pickers on the next turn of the main actor, without a fixed delay.
struct ConversationFooter<Content: View>: View {
    @ViewBuilder let content: () -> Content
    @State private var ready = false

    var body: some View {
        if ready {
            content()
        } else {
            Color.clear.frame(height: 100).task {
                await Task.yield()
                if !Task.isCancelled { ready = true }
            }
        }
    }
}

extension View {
    @ViewBuilder func transcriptTargets(side: Bool = false) -> some View {
        if #available(iOS 18, *), !side {
            self
        } else {
            scrollTargetLayout()
        }
    }
}

/// Pin to the newest message on entry and on a local send. Reading older
/// messages should survive remote replies, pagination and keyboard changes.
struct TranscriptViewport: ViewModifier {
    static let end = "talos.transcript.end"
    let loaded: Bool
    let outgoing: String?
    var failed = false
    var decision: PendingAction? = nil
    var followSide = false
    var latestTeamReceipt: AgentReceipt? = nil
    var sidePosition: Binding<String?>? = nil
    @State private var readingHistory = false
    @State private var position: String?
    @State private var away = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if !loaded && outgoing == nil && !failed {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            transcript(content)
        }
    }

    private func transcript(_ content: Content) -> some View {
        ScrollViewReader { reader in
            positioned(content, reader: reader)
                .scrollDismissesKeyboard(.interactively)
                .onChange(of: outgoing) { _, text in
                    if text != nil {
                        readingHistory = false
                        reader.scrollTo(Self.end, anchor: .bottom)
                    }
                }
                .onChange(of: latestTeamReceipt, initial: true) { _, receipt in
                    // A handoff or Work reply can add several rows without a local send.
                    guard receipt != nil, decision == nil, !readingHistory else { return }
                    if #available(iOS 18, *) { reader.scrollTo(Self.end, anchor: .bottom) }
                }
                .onChange(of: decision) { _, target in
                    if target != nil { reader.scrollTo("decision", anchor: .top) }
                }
                .safeAreaInset(edge: .bottom, spacing: -52) {
                    Button {
                        readingHistory = false
                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.24)) {
                            reader.scrollTo(Self.end, anchor: .bottom)
                        }
                    } label: {
                        Image(systemName: "arrow.down")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(TalosPalette.ink)
                            .frame(width: 36, height: 36)
                            .background(.regularMaterial, in: Circle())
                            .overlay(Circle().strokeBorder(TalosPalette.line, lineWidth: 0.75))
                            .shadow(color: .black.opacity(0.1), radius: 5, y: 2)
                            .frame(width: 44, height: 44).contentShape(Circle())
                    }
                    .accessibilityLabel("回到最新消息")
                    .accessibilityIdentifier("session.jumpToLatest")
                    .buttonStyle(.plain)
                    .padding(.bottom, 8)
                    .opacity(away ? 1 : 0)
                    .allowsHitTesting(away)
                    .accessibilityHidden(!away)
                }
        }
    }

    @ViewBuilder private func positioned(_ content: Content, reader: ScrollViewProxy) -> some View {
        if #available(iOS 18, *), let sidePosition {
            tracking(content, reader: reader)
                .scrollPosition(id: Binding(get: { sidePosition.wrappedValue }, set: { value in
                    if readingHistory, let value { sidePosition.wrappedValue = value }
                }), anchor: .top)
                .onAppear { if sidePosition.wrappedValue != nil { readingHistory = true } }
                .onChange(of: readingHistory) { _, value in
                    if !value { sidePosition.wrappedValue = nil }
                }
        } else if let sidePosition {
            tracking(content, reader: reader)
                .onAppear {
                    if let saved = sidePosition.wrappedValue {
                        readingHistory = true
                        position = saved
                    }
                }
                .onChange(of: position) { _, value in
                    guard let value else { return }
                    sidePosition.wrappedValue = value == Self.end ? nil : value
                }
        } else { tracking(content, reader: reader) }
    }

    @ViewBuilder private func tracking(_ content: Content, reader: ScrollViewProxy) -> some View {
        if #available(iOS 18, *) {
            // A second position binding can overshoot the end as lazy rows resolve.
            content.defaultScrollAnchor(.bottom).defaultScrollAnchor(.top, for: .alignment)
                // A Side can shrink from full screen to half height as the keyboard dismisses.
                // Keep following until the user scrolls up, including a later final-answer row.
                .onScrollGeometryChange(for: CGFloat.self) { geometry in
                    followSide ? geometry.contentSize.height + geometry.contentInsets.bottom - geometry.visibleRect.height : 0
                } action: { _, _ in
                    if followSide && !readingHistory { reader.scrollTo(Self.end, anchor: .bottom) }
                }
                .onScrollPhaseChange { old, phase in
                    if phase == .interacting { readingHistory = true }
                    if phase == .idle && (old == .interacting || old == .decelerating) { readingHistory = away }
                }
                // Lazy rows can appear and disappear several times per frame.
                // Only cross the visibility threshold once the reader scrolls away.
                .onScrollGeometryChange(for: Bool.self) { geometry in
                    geometry.contentSize.height + geometry.contentInsets.bottom - geometry.visibleRect.maxY > 44
                } action: { _, value in
                    away = value
                }
        } else {
            content.defaultScrollAnchor(.bottom)
                .scrollPosition(id: $position, anchor: .bottom)
                .onChange(of: loaded, initial: true) { _, ready in
                    if ready && sidePosition?.wrappedValue == nil { position = Self.end }
                }
                .onChange(of: position) { _, id in away = id != Self.end }
        }
    }
}
#endif
