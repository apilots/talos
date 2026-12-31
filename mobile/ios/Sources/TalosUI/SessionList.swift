#if os(iOS)
import SwiftUI

/// Keep the same margins on Home, Project detail and search. A native List
/// handles vertical scrolling. Session management lives in the conversation.
package struct SessionList<Rows: View>: View {
    @ViewBuilder private let rows: () -> Rows

    package init(@ViewBuilder rows: @escaping () -> Rows) {
        self.rows = rows
    }

    package var body: some View {
        List {
            rows()
                .listRowInsets(EdgeInsets(top: 0, leading: 22, bottom: 0, trailing: 22))
                .listRowBackground(TalosPalette.base)
                .listRowSeparator(.hidden)
        }
        .environment(\.defaultMinListRowHeight, 0)
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .background(TalosPalette.base)
        .scrollDismissesKeyboard(.interactively)
    }
}
#endif
