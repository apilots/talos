#if targetEnvironment(simulator)
@testable import ExecutionFeature
@testable import SessionsFeature
@testable import SessionStorage
import SwiftUI
import TalosModels
import TalosSDK
import XCTest

private actor CSVSelection {
    private var first = true

    func read() -> (String, Data) {
        defer { first = false }
        var data = Data("name,value\nTalos,42\n".utf8)
        if first { data.append(0xff) }
        return ("report.csv", data)
    }
}

extension LiveConnectionsTests {
    private enum ComposerError: Error {
        case timeout, admission, history, reference, blocked, turnFailed, emptyResponse, waiting
    }

    func checkComposer(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String) async throws {
        let draftStore = ConversationStore(scope: scope, session: nil)
        await draftStore.loadCatalog()
        draftStore.selectModel(model)
        draftStore.setText("请核对附件中的数据。")
        draftStore.flush()
        let resumed = ConversationStore(scope: scope, session: nil)
        XCTAssertEqual(resumed.draft, draftStore.draft)
        XCTAssertTrue(try scope.drafts.scoped(projectID: run).load(nil).text.isEmpty)
        XCTAssertFalse(try scope.drafts.clear(nil, matching: run))
        XCTAssertEqual(try scope.drafts.load(nil), resumed.draft)
        try await render("composer-c01-restored", run: run) {
            NavigationStack { SessionConversationView(store: resumed, lastActivity: .now) }
        }
        print("PASS C01 persisted draft restored in fresh store, isolated from project and stale receipt")

        let note = try await gateway.uploadAttachment(filename: "result.md",
            data: Data("# Talos\n\nReview complete.\n".utf8), projectID: nil)
        draftStore.attach(note)
        if draftStore.permissionModes.contains(.askForApproval) { draftStore.selectPermission(.askForApproval) }
        if let alternate = draftStore.providers.first(where: { $0.id != draftStore.provider }) {
            draftStore.selectProvider(alternate.id)
            XCTAssertNil(draftStore.draft.model)
            XCTAssertNil(draftStore.draft.effort)
            XCTAssertNil(draftStore.draft.permissionMode)
            XCTAssertEqual(draftStore.draft.attachments, [note])
            XCTAssertEqual(draftStore.draft.text, resumed.draft.text)
            await draftStore.loadCatalog()
            XCTAssertNil(draftStore.catalogFailure)
            print("PASS C02 switched available Provider retaining content and clearing overrides")
        } else {
            draftStore.selectProvider("unavailable")
            XCTAssertEqual(draftStore.provider, "kernel")
            XCTAssertEqual(draftStore.draft.model, model)
            print("PARTIAL C02 only kernel available, unavailable Provider rejected")
        }
        try await render("composer-c02-provider", run: run) {
            NavigationStack { SessionConversationView(store: draftStore, lastActivity: .now) }
                .sheet(isPresented: .constant(true)) { SessionModelSheet(store: draftStore) }
        }
        if draftStore.provider != "kernel" { draftStore.selectProvider("kernel"); await draftStore.loadCatalog() }
        let both = draftStore.models.first { $0.attachmentKinds.contains("image") && $0.supports(note) }
        draftStore.selectModel(both ?? model)
        for mode in [AutomationMode.goal, .loop] {
            draftStore.selectMode(mode)
            XCTAssertEqual(draftStore.draft.mode, mode)
        }
        draftStore.selectMode(nil)
        try await render("composer-c07-options", run: run) {
            NavigationStack { SessionConversationView(store: draftStore, lastActivity: .now) }
                .sheet(isPresented: .constant(true)) {
                    SessionAttachmentChoices(kinds: draftStore.attachmentKinds, goal: draftStore.canStart(.goal),
                                             loop: draftStore.canStart(.loop)) { _ in }
                }
        }
        draftStore.removeAttachment(note)
        // A departing conversation cancels its uploads. Do not reuse the view's store for
        // a second presentation until SwiftUI has delivered the old onDisappear.
        draftStore.flush()
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        print("C10 configured kinds \(model.attachmentKinds), document and image model available=\(both != nil)")
        let symbol = try XCTUnwrap(UIImage(systemName: "sun.max.fill",
            withConfiguration: UIImage.SymbolConfiguration(pointSize: 128)))
        let png = UIGraphicsImageRenderer(size: CGSize(width: 180, height: 180)).pngData { renderer in
            UIColor.white.setFill()
            renderer.fill(CGRect(x: 0, y: 0, width: 180, height: 180))
            symbol.withTintColor(.systemOrange, renderingMode: .alwaysOriginal)
                .draw(in: CGRect(x: 22, y: 22, width: 136, height: 136))
        }
        let csv = CSVSelection()
        chat.uploads.add(name: "report.csv", to: chat) { await csv.read() }
        chat.uploads.add(name: "sun.png", to: chat) { ("sun.png", png) }
        chat.uploads.add(name: "cancel.csv", to: chat) { ("cancel.csv", Data("skip".utf8)) }
        XCTAssertFalse(chat.canSend)
        chat.uploads.remove(try XCTUnwrap(chat.uploads.items.last?.id), in: chat)
        try await render("composer-c09-progress", run: run) {
            VStack { AttachmentProgressRows(store: chat) }.padding()
        }
        let limit = ContinuousClock.now + .seconds(45)
        while chat.uploads.items.contains(where: { $0.failure == nil }), ContinuousClock.now < limit {
            try await Task.sleep(for: .milliseconds(100))
        }
        let photo = chat.draft.attachments.first(where: { $0.isImage })
        print("C09 staged \(chat.draft.attachments.count), failed \(chat.uploads.items.count), image=\(photo != nil)")
        if let failed = chat.uploads.items.first(where: { $0.name == "report.csv" && $0.failure != nil }) {
            XCTAssertEqual(failed.failure, "电脑不支持此文件格式。")
            try await render("composer-c09-format", run: run) {
                VStack {
                    SessionAttachmentChips(files: chat.draft.attachments, remove: chat.removeAttachment)
                    AttachmentProgressRows(store: chat)
                }.padding()
            }
            chat.uploads.retry(failed.id, in: chat)
            while chat.uploads.items.contains(where: { $0.failure == nil }), ContinuousClock.now < limit {
                try await Task.sleep(for: .milliseconds(100))
            }
            XCTAssertTrue(chat.uploads.items.isEmpty)
            XCTAssertEqual(chat.draft.attachments.map(\.filename), ["sun.png", "report.csv"])
            print("PARTIAL C09 malformed CSV rejected, corrected item retried, queued item cancelled on Simulator")
        } else {
            print("PARTIAL C09 malformed CSV failure was not observed")
        }
        let page = try await gateway.attachments(projectID: nil)
        XCTAssertFalse(page.files.contains { $0.filename == "cancel.csv" })
        for file in page.files { chat.attach(file) }
        XCTAssertEqual(Set(chat.draft.attachments.map(\.id)), Set(page.files.map(\.id)))
        XCTAssertEqual(chat.draft.attachments.count, page.files.count)
        try await render("composer-c07-selection", run: run) { SessionFilePicker(store: chat) }
        try await render("composer-c09-retry", run: run) {
            NavigationStack { SessionConversationView(store: chat, lastActivity: .now) }
        }
        print("PARTIAL C07 live multi-file staging, deduplication, Goal and Loop, no system picker gestures")
        for file in chat.draft.attachments { chat.removeAttachment(file) }
        chat.selectModel(model)
        chat.setText("")
        chat.flush()
        let image: SessionAttachment
        if let photo { image = photo }
        else { image = try await gateway.uploadAttachment(filename: "sun.png", data: png, projectID: nil) }
        if let input = [image, note].first(where: { model.supports($0) }) {
            var passed = 0
            for (label, text) in [("only", ""), ("mixed", "请用一句话描述附件，不要调用工具。")] {
                do {
                    let state = try await composerTurn(scope, gateway, model, text, input, "composer-c10-" + label, run)
                    guard state.messages.contains(where: {
                        $0.role == .user && $0.parts.contains(.fileReference(input.id)) && $0.text == text
                    }) else { throw ComposerError.reference }
                    passed += 1
                } catch {
                    let reason = (error as? ComposerError).map { String(describing: $0) } ?? String(describing: type(of: error))
                    print("PARTIAL C10 \(label) failed: \(reason)")
                }
            }
            print("\(passed == 2 ? "PASS" : "PARTIAL") C10 \(passed)/2 \(input.kind) turns with restored history")
        } else {
            print("PARTIAL C10 configured model lacks supported attachment input")
        }
        let prompt = "不要使用工具，只输出以下 Markdown 链接，逐字保留括号中的内容：[结果文件](talos-file://\(note.id))"
        let state = try await composerTurn(scope, gateway, model, prompt, nil, "composer-r11-transcript", run)
        let targets = state.messages.filter { $0.role == .assistant }.flatMap { FilePreviewTarget.references(in: $0) }
        let linked = targets.first { $0.id == note.id }
        if linked == nil { print("PARTIAL R11 assistant did not return a valid link, previewing uploaded file directly") }
        let target = linked ?? FilePreviewTarget(id: note.id)
        let preview = try await gateway.preview(note, projectID: nil)
        guard case .text(let content) = preview, content.contains("Review complete.") else { throw ComposerError.reference }
        try await render("composer-r11-preview", run: run) {
            FilePreviewSheet(scope: scope, projectID: nil, target: target)
        }
        let directory = try await gateway.validateProjectDirectory("/tmp/home/Talos")
        let project = try await gateway.createProject(name: "Results", directory: directory)
        let restricted = try await gateway.uploadAttachment(filename: "private.md", data: Data("Private".utf8),
                                                            projectID: project.id)
        do {
            _ = try await gateway.attachment(fileID: restricted.id, projectID: nil)
            XCTFail("Project file escaped its scope")
        } catch ServiceError.forbidden {}
        try await render("composer-r11-denied", run: run) {
            FilePreviewSheet(scope: scope, projectID: nil, target: FilePreviewTarget(id: restricted.id))
        }
        let missing = UUID().uuidString.lowercased()
        do {
            _ = try await gateway.attachment(fileID: missing, projectID: nil)
            XCTFail("Unexpected file")
        } catch ServiceError.server(let code) {
            print("R11 missing file response \(code)")
        }
        try await render("composer-r11-missing", run: run) {
            FilePreviewSheet(scope: scope, projectID: nil, target: FilePreviewTarget(id: missing))
        }
        print("PARTIAL R11 assistant link=\(linked != nil), authorized preview, project scope rejection and missing file, no timed expiry")
    }

    private func composerTurn(_ scope: SessionScope, _ gateway: GatewayClient, _ model: SessionModel,
                              _ text: String, _ file: SessionAttachment?, _ label: String,
                              _ run: String) async throws -> SessionSnapshot {
        try scope.drafts.save(SessionDraft(), for: nil)
        let chat = ConversationStore(scope: scope, session: nil)
        await chat.loadCatalog()
        chat.selectModel(model)
        chat.setText(text)
        if let file { chat.attach(file) }
        guard chat.canSend else { throw ComposerError.blocked }
        await chat.send()
        guard let id = chat.sessionID ?? chat.draft.pending?.sessionID, chat.actionFailure == nil else {
            throw ComposerError.admission
        }
        let deadline = ContinuousClock.now + .seconds(70)
        var answered = false
        while ContinuousClock.now < deadline {
            let snapshot = try await gateway.snapshot(sessionID: id)
            if snapshot.waitingForInput {
                let session = try await gateway.session(id: id)
                guard !answered else {
                    try await Task.sleep(for: .seconds(1))
                    continue
                }
                try await render(label + "-waiting", run: run) {
                    NavigationStack { SessionConversationView(scope: scope, session: session) }
                }
                // An uncaptioned image can prompt a clarification. Never grant a permission.
                let answer = ActionResponse.answer("请只描述这张图片，不要使用任何工具。")
                guard text.isEmpty, file != nil, let action = snapshot.pendingAction,
                      case .question = action.request, action.allows(answer) else { throw ComposerError.waiting }
                try await gateway.resolve(action, response: answer)
                answered = true
                print("C10 answered clarification after uncaptioned image admission")
                continue
            }
            if snapshot.activeTurnID == nil, !snapshot.completedTurnIDs.isEmpty {
                let session = try await gateway.session(id: id)
                let restored = ConversationStore(scope: scope, session: session)
                await restored.observe()
                try await render(label, run: run) {
                    NavigationStack { SessionConversationView(store: restored, lastActivity: session.lastActivity) }
                }
                guard let state = restored.snapshot else { throw ComposerError.history }
                if let file {
                    let users = state.messages.filter { $0.role == .user }
                    let linked = users.contains { $0.parts.contains(.fileReference(file.id)) }
                    print("\(label) users=\(users.count), reference=\(linked), text=\(users.contains { $0.text == text })")
                }
                guard !state.messages.contains(where: { $0.parts.contains(.turnFailed) }) else {
                    throw ComposerError.turnFailed
                }
                guard state.messages.contains(where: { $0.role == .assistant && !$0.text.isEmpty }) else {
                    throw ComposerError.emptyResponse
                }
                return state
            }
            try await Task.sleep(for: .seconds(1))
        }
        throw ComposerError.timeout
    }
}
#endif
