#if os(iOS)
import TalosModels
import TalosUI
import SwiftUI

/// Only accepts read capabilities. Child Sessions never inherit the parent's composer or approval controls.
@MainActor
package struct SubagentTray: View {
    private let running: Bool
    private let ready: Bool
    @State private var store: SubagentStore
    private let dock: ActivityDock
    @Binding private var detail: SessionChild?
    @State private var pendingHistoryChild: SessionChild?
    @Binding private var showingHistory: Bool
    @Environment(\.scenePhase) private var phase

    package init(service: any SubagentServing, sessionID: String, running: Bool, ready: Bool,
                 showingHistory: Binding<Bool>, dock: ActivityDock, detail: Binding<SessionChild?>) {
        self.dock = dock
        _detail = detail
        _store = State(initialValue: SubagentStore(service: service, sessionID: sessionID))
        self.running = running
        self.ready = ready
        _showingHistory = showingHistory
    }

    package var body: some View {
        let showing = dock.binding(for: .children)
        VStack(spacing: 0) {
            if store.active > 0 || store.failed || showing.wrappedValue {
                ActivityPill(subagents: title, showing: showing)
                    .accessibilityIdentifier("session.children")
                    .activityPopover(showing: showing) {
                        SubagentPanel(store: store, select: open) { dock.dismiss(.children) }
                    }
            }
        }
        .sheet(isPresented: $showingHistory, onDismiss: {
            defer { pendingHistoryChild = nil }
            if ready, let child = pendingHistoryChild { detail = child }
        }) {
            SubagentPanel(store: store, select: { child in
                pendingHistoryChild = child
                showingHistory = false
            }) { showingHistory = false }
                .task { if ready { await store.reload() } }
                .environment(\.activitySheet, true)
                .presentationDetents(store.children.isEmpty ? [.height(160)] : [.medium, .large])
                .presentationBackground(TalosPalette.panel)
        }
        .task(id: ready ? running : nil) {
            if ready { await store.observe(parentRunning: running) }
        }
        .onChange(of: store.children, initial: true) { _, children in
            if children.isEmpty && !store.failed { dock.dismiss(.children) }
        }
        .onChange(of: ready) { _, ready in if !ready { dismiss() } }
        .onChange(of: phase) { _, phase in if phase == .background { dismiss() } }
        .onDisappear { dismiss() }
    }

    private var title: LocalizedStringKey {
        if store.failed { return "子代理 · 刷新失败" }
        if store.active == 0 { return "子代理记录" }
        return "\(store.active) 个子代理"
    }

    private func open(_ child: SessionChild) {
        dock.dismiss(.children)
        showingHistory = false
        detail = child
    }

    private func dismiss() {
        dock.dismiss(.children)
        detail = nil
        pendingHistoryChild = nil
        showingHistory = false
    }
}
#endif
