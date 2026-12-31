#if os(iOS)
import SwiftUI
import UIKit

struct SessionQuickActions: View {
    let id: String
    let editable: Bool
    let pinned: Bool?
    let rename: () -> Void
    let pin: (Bool) -> Void

    var body: some View {
        if editable {
            Button("重命名", systemImage: "pencil", action: rename)
            if let pinned {
                Button { pin(!pinned) } label: {
                    Label(pinned ? "取消置顶" : "置顶", systemImage: pinned ? "pin.slash" : "pin")
                }
            }
        }
        Button("复制会话 ID", systemImage: "doc.on.doc") {
            UIPasteboard.general.string = id
        }
    }
}

struct SessionRename: ViewModifier {
    @Binding var presented: Bool
    @Binding var proposal: String
    let title: String
    let enabled: Bool
    let save: (String) -> Void

    private var validated: String? {
        let value = proposal.trimmingCharacters(in: .whitespacesAndNewlines)
        return enabled && !value.isEmpty && value != "Untitled Session" && value != title ? value : nil
    }

    func body(content: Content) -> some View {
        content.alert("重命名会话", isPresented: $presented) {
            TextField("会话名称", text: $proposal)
                .accessibilityIdentifier("session.rename.title")
            Button("取消", role: .cancel) {}
            Button("保存") {
                // The alert can retain its first enabled action across subsequent keystrokes.
                if let latest = validated { save(latest) }
            }
            .disabled(validated == nil)
        }
    }
}
#endif
