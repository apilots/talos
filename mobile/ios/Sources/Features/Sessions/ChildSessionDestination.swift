#if os(iOS)
import SwiftUI
import TalosModels

@MainActor @Observable
final class ChildNavigation {
    var child: SessionChild? {
        didSet { if child?.id != oldValue?.id { detail = nil } }
    }
    var detail: ConversationStore?
}

/// The parent-scoped roster supplies the child identity. A delegated Session
/// can expose history and events without being listed as an ordinary chat.
struct ChildSessionDestination: View {
    let scope: SessionScope
    let project: SessionProject?
    let child: SessionChild
    let navigation: ChildNavigation

    var body: some View {
        Group {
            if let store = navigation.detail, store.sessionID == child.id {
                SessionConversationView(store: store, lastActivity: child.statusAt)
            } else { ProgressView() }
        }
        .onAppear {
            guard navigation.child?.id == child.id, navigation.detail == nil else { return }
            navigation.detail = ConversationStore(scope: scope, session: nil, project: project, child: child)
        }
    }
}
#endif
