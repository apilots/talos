#if targetEnvironment(simulator)
@testable import SessionsFeature
@testable import SessionStorage
import SwiftUI
import TalosModels
import TalosSDK
import XCTest

private actor RecoverableCSV {
    private var malformed = true

    func read() -> (String, Data) {
        var bytes = Data("id,value\n1,42\n".utf8)
        if malformed { bytes.append(0xff) }
        malformed = false
        return ("recovery.csv", bytes)
    }
}

extension LiveConnectionsTests {
    private enum RecoveryError: Error { case timeout, dirtyDraft, format, staging, removal }

    func checkAttachmentRecovery(scope: SessionScope, gateway: GatewayClient, run: String) async throws {
        let chat = ConversationStore(scope: scope, session: nil)
        guard chat.draft.attachments.isEmpty, chat.draft.pending == nil else { throw RecoveryError.dirtyDraft }
        defer { chat.uploads.cancelAll() }

        func waitForUploads() async throws {
            let deadline = ContinuousClock.now + .seconds(45)
            while chat.uploads.items.contains(where: { $0.failure == nil }) {
                guard ContinuousClock.now < deadline else { throw RecoveryError.timeout }
                try await Task.sleep(for: .milliseconds(100))
            }
        }

        let csv = RecoverableCSV()
        let cancelled = "cancel-\(run).md"
        chat.uploads.add(name: "recovery.csv", to: chat) { await csv.read() }
        chat.uploads.add(name: "control.md", to: chat) { ("control.md", Data("# Control\n".utf8)) }
        chat.uploads.add(name: cancelled, to: chat) { (cancelled, Data("cancel".utf8)) }
        chat.uploads.remove(try XCTUnwrap(chat.uploads.items.last?.id), in: chat)
        try await waitForUploads()
        guard chat.uploads.items.count == 1, let failed = chat.uploads.items.first,
              failed.name == "recovery.csv", failed.failure == "电脑不支持此文件格式。",
              !chat.canSend, chat.draft.attachments.count == 1,
              let control = chat.draft.attachments.first, control.filename == "control.md"
        else { throw RecoveryError.format }
        try await render("c09-format-compact", run: run) {
            VStack {
                SessionAttachmentChips(files: chat.draft.attachments, remove: chat.removeAttachment)
                AttachmentProgressRows(store: chat)
            }
            .frame(width: 320)
            .dynamicTypeSize(.accessibility2)
            .environment(\.locale, Locale(identifier: "en"))
        }
        chat.uploads.retry(failed.id, in: chat)
        try await waitForUploads()
        guard chat.uploads.items.isEmpty, chat.draft.attachments.count == 2,
              chat.draft.attachments.first == control, let corrected = chat.draft.attachments.last,
              corrected.filename == "recovery.csv", corrected.id != control.id
        else { throw RecoveryError.staging }
        let page = try await gateway.attachments(projectID: nil)
        guard !page.files.contains(where: { $0.filename == cancelled }),
              page.files.contains(control), page.files.contains(corrected)
        else { throw RecoveryError.staging }
        chat.removeAttachment(control)
        guard try scope.drafts.load(nil).attachments == [corrected] else { throw RecoveryError.removal }
        chat.removeAttachment(corrected)
        guard try scope.drafts.load(nil).attachments.isEmpty else { throw RecoveryError.removal }
        let remote = try await gateway.attachment(fileID: corrected.id, projectID: nil)
        guard remote == corrected else { throw RecoveryError.removal }
        print("PARTIAL C09 Simulator verified CSV rejection, independent MD, queued cancellation, retry, draft removal and retained remote file")
    }
}
#endif
