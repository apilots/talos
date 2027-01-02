#if os(iOS)
import SwiftUI
import TalosUI
import TalosModels

@MainActor
struct ComposerInput: View {
    let store: ConversationStore
    let placeholder: LocalizedStringKey
    let member: Bool
    let established: Bool
    let hasModels: Bool
    let hasSessionCommands: Bool
    @Binding var choosingModel: Bool
    @Binding var showingPlugins: Bool
    @Binding var isComposing: Bool
    let onSubmit: () -> Void
    let onCommand: (ComposerCommand) -> Void

    @Environment(\.isEnabled) private var enabled
    @State private var selection = ComposerSelection()
    @State private var pluginInsertion: ComposerEdit?
    @State private var focusRequest: UUID?
    @State private var dismissed: ComposerTrigger?
    @State private var highlighted: Int?
    @State private var result: SkillResult?

    private struct Request: Equatable {
        let owner: ObjectIdentifier
        let trigger: ComposerTrigger
    }

    private struct SkillResult {
        let request: Request
        let skills: [ComposerSkill]
        let error: String?
    }

    // The provisional bubble owns the text while admission is pending. Keep the
    // stored draft untouched so a failed request restores the editor verbatim.
    private var text: String {
        store.sending && store.outgoingText != nil ? "" : store.draft.text
    }

    private var trigger: ComposerTrigger? {
        guard enabled, !store.sending, !showingPlugins, store.scope.drafts.isCurrent else { return nil }
        return .active(in: text, selection: selection.range(in: text), composing: isComposing)
    }

    private var request: Request? {
        guard let trigger, trigger != dismissed else { return nil }
        return Request(owner: ObjectIdentifier(store), trigger: trigger)
    }

    private var commands: [ComposerCommand] {
        ComposerCommand.available(hasSessionCommands: hasSessionCommands, hasModels: established && hasModels,
                                  goal: store.canStart(.goal), loop: store.canStart(.loop), side: store.canOpenSide)
    }

    private func suggestions(_ request: Request) -> [ComposerSuggestion] {
        request.trigger.suggestions(commands: commands,
                                    skills: result?.request == request ? result?.skills ?? [] : [])
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let request {
                ComposerSuggestionList(items: suggestions(request), highlighted: highlighted,
                                       loading: result?.request != request,
                                       error: result?.request == request ? result?.error : nil,
                                       close: { dismissed = request.trigger },
                                       select: { choose($0, for: request) })
                Divider()
            }
            ComposerTextView(text: text, identifier: member ? "team.chat.input" : (store.isSide ? "session.side.message" : "session.message"),
                             selection: selection, change: edit, handleKey: handleKey, focusRequest: focusRequest)
                .background(alignment: .topLeading) {
                    if text.isEmpty && !isComposing {
                        Text(placeholder).font(.callout).foregroundStyle(TalosPalette.muted)
                            .padding(.top, 2).allowsHitTesting(false)
                    }
                }
                .padding(.horizontal, 9)
                .disabled(store.sending)
        }
        .onAppear {
            if store.isSide && store.sessionID == nil && text.isEmpty { focusRequest = UUID() }
        }
        .onChange(of: trigger) { _, current in if current != dismissed { dismissed = nil } }
        .onChange(of: request) { _, _ in highlighted = nil }
        .task(id: request) { [request] in
            result = nil
            guard let request else { return }
            do {
                try await Task.sleep(for: .milliseconds(120))
                let service = store.scope.service as? any ComposerSkillServing
                let skills = try await service?.suggestSkills(query: request.trigger.query) ?? []
                try Task.checkCancellation()
                result = SkillResult(request: request, skills: skills, error: nil)
            } catch {
                guard !Task.isCancelled else { return }
                let message = store.scope.explain(error, fallback: "无法加载技能")
                result = SkillResult(request: request, skills: [], error: message)
            }
        }
        .sheet(isPresented: $showingPlugins, onDismiss: {
            defer { pluginInsertion = nil }
            guard let insertion = pluginInsertion, text == insertion.text else { return }
            focusRequest = UUID()
        }) {
            PluginSkillPicker(scope: store.scope) { skill in
                if let edit = ComposerEdit.insertPlugin(skill.name, in: text, selection: selection.range(in: text)) {
                    apply(edit)
                    pluginInsertion = edit
                }
                showingPlugins = false
            }
        }
    }

    private func edit(_ value: String, _ range: NSRange, _ composing: Bool) {
        if isComposing != composing { isComposing = composing }
        if selection.text != value || selection.range != range {
            selection = ComposerSelection(text: value, range: range)
        }
        if !composing { store.setText(value) }
    }

    private func apply(_ edit: ComposerEdit) {
        guard !store.sending, store.scope.drafts.isCurrent else { return }
        store.setText(edit.text)
        selection = ComposerSelection(text: edit.text, range: NSRange(location: edit.cursor, length: 0))
        dismissed = trigger
    }

    private func choose(_ item: ComposerSuggestion, for current: Request) {
        guard current == request, suggestions(current).contains(item) else { return }
        switch item {
        case .skill(let skill):
            if let edit = current.trigger.replacing(in: text, skill: skill.name) { apply(edit) }
        case .command(let command):
            guard let edit = current.trigger.replacing(in: text, skill: nil) else { return }
            if command == .side {
                store.openSide(question: edit.text.trimmingCharacters(in: .whitespacesAndNewlines))
                return
            }
            apply(edit)
            switch command {
            case .model: choosingModel = true
            case .goal: store.selectMode(.goal)
            case .loop: store.selectMode(.loop)
            default: onCommand(command)
            }
        }
    }

    private func handleKey(_ key: UIKeyboardHIDUsage) -> Bool {
        guard let request else { return false }
        let items = suggestions(request)
        switch key {
        case .keyboardEscape: dismissed = request.trigger
        case .keyboardDownArrow, .keyboardUpArrow:
            guard !items.isEmpty else { return true }
            let delta = key == .keyboardDownArrow ? 1 : -1
            highlighted = max(0, min(items.count - 1, (highlighted ?? 0) + delta))
        case .keyboardReturnOrEnter, .keyboardTab:
            let trigger = request.trigger
            if key == .keyboardReturnOrEnter, store.provider != "kernel", highlighted == nil,
               trigger.slash, trigger.range.location == 0, !trigger.query.isEmpty {
                if NSMaxRange(trigger.range) == text.utf16.count,
                   let exact = ComposerCommand(rawValue: trigger.query.lowercased()),
                   exact != .compact, commands.contains(exact) {
                    choose(.command(exact), for: request)
                } else if store.canSend { onSubmit() }
            } else if items.indices.contains(highlighted ?? 0) {
                choose(items[highlighted ?? 0], for: request)
            }
        default: return false
        }
        return true
    }
}
#endif
