#if os(iOS)
import SwiftUI
import TalosUI

// A selection belongs to a specific draft. For restored or recalled text, start at the end.
struct ComposerSelection {
    var text = ""
    var range = NSRange(location: 0, length: 0)

    func range(in draft: String) -> NSRange {
        text == draft ? range : NSRange(location: draft.utf16.count, length: 0)
    }
}

struct ComposerTextView: UIViewRepresentable {
    let text: String
    let identifier: String
    let selection: ComposerSelection
    let change: (String, NSRange, Bool) -> Void
    let handleKey: (UIKeyboardHIDUsage) -> Bool
    var focusRequest: UUID? = nil
    @Environment(\.isEnabled) private var enabled

    final class Editor: UITextView {
        var handleKey: ((UIKeyboardHIDUsage) -> Bool)?

        override func unmarkText() {
            let wasMarked = markedTextRange != nil
            super.unmarkText()
            // Some keyboards commit without changing the text or selection.
            if wasMarked { delegate?.textViewDidChange?(self) }
        }

        override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            if markedTextRange == nil, presses.count == 1, let key = presses.first?.key,
               key.modifierFlags.intersection([.shift, .command, .control, .alternate]).isEmpty,
               handleKey?(key.keyCode) == true { return }
            super.pressesBegan(presses, with: event)
        }
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: ComposerTextView
        var updating = false
        var lastFocusRequest: UUID?

        init(_ parent: ComposerTextView) { self.parent = parent }

        func textViewShouldBeginEditing(_ textView: UITextView) -> Bool { parent.enabled }

        func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            parent.enabled
        }

        func textViewDidChange(_ view: UITextView) {
            guard !updating, parent.enabled else { return }
            parent.change(view.text, view.selectedRange, view.markedTextRange != nil)
        }

        func textViewDidChangeSelection(_ view: UITextView) { textViewDidChange(view) }
        func textViewDidEndEditing(_ view: UITextView) { textViewDidChange(view) }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> Editor {
        let editor = Editor()
        editor.delegate = context.coordinator
        editor.font = .preferredFont(forTextStyle: .callout)
        editor.adjustsFontForContentSizeCategory = true
        editor.textContainer.lineFragmentPadding = 0
        editor.textContainerInset = UIEdgeInsets(top: 2, left: 0, bottom: 2, right: 0)
        editor.backgroundColor = .clear
        editor.textColor = UIColor(TalosPalette.ink)
        editor.autocapitalizationType = .none
        editor.autocorrectionType = .no
        editor.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return editor
    }

    func updateUIView(_ editor: Editor, context: Context) {
        context.coordinator.parent = self
        editor.handleKey = handleKey
        editor.accessibilityIdentifier = identifier
        // Changing isEditable on the first responder here re-enters SwiftUI's
        // responder graph. Block edits through the delegate and resign after layout.
        if editor.isEditable != enabled {
            DispatchQueue.main.async { [weak editor, weak coordinator = context.coordinator] in
                guard let editor, let coordinator, editor.delegate === coordinator else { return }
                let editable = coordinator.parent.enabled
                if !editable && editor.isFirstResponder { editor.resignFirstResponder() }
                if editor.isEditable != editable { editor.isEditable = editable }
            }
        }
        context.coordinator.updating = true
        defer { context.coordinator.updating = false }
        // Never assign text or move the insertion point while an IME owns the marked range.
        guard editor.markedTextRange == nil else { return }
        if editor.text != text { editor.text = text }
        let range = selection.range(in: text)
        if let focusRequest, context.coordinator.lastFocusRequest != focusRequest {
            context.coordinator.lastFocusRequest = focusRequest
            DispatchQueue.main.async { [weak editor, weak coordinator = context.coordinator] in
                guard let editor, let coordinator, coordinator.parent.enabled,
                      coordinator.parent.focusRequest == focusRequest,
                      editor.markedTextRange == nil, editor.window != nil else { return }
                editor.becomeFirstResponder()
            }
        }
        if editor.selectedRange != range {
            editor.selectedRange = range
            editor.scrollRangeToVisible(range)
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: Editor, context: Context) -> CGSize? {
        guard let width = proposal.width, width > 0, let font = uiView.font else { return nil }
        let height = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        return CGSize(width: width, height: min(max(24, height), ceil(font.lineHeight * 5 + 4)))
    }
}
#endif
