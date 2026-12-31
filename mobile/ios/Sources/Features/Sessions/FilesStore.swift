import Foundation
import Observation
import SessionStorage
import TalosModels

@Observable @MainActor
final class FilesStore {
    let scope: SessionScope
    let projectID: String?
    private(set) var files: [SessionAttachment] = []
    private(set) var dates: [String: Date] = [:]
    private(set) var loading = false
    private(set) var failure: String?
    private var revision = 0

    init(scope: SessionScope, projectID: String?) {
        self.scope = scope.scoped(projectID: projectID)
        self.projectID = projectID
    }

    func matching(_ search: String) -> [SessionAttachment] {
        let text = search.trimmingCharacters(in: .whitespacesAndNewlines)
        return files.filter {
            text.isEmpty || $0.filename.localizedStandardContains(text) || $0.mimeType.localizedStandardContains(text)
        }
    }

    func reload() async {
        guard scope.drafts.isCurrent else { return }
        revision += 1
        let request = revision
        func current() -> Bool { revision == request && scope.drafts.isCurrent && !Task.isCancelled }
        loading = true
        failure = nil
        defer { if revision == request { loading = false } }
        do {
            guard let service = scope.service as? any AttachmentServing else { throw ServiceError.invalidRequest }
            var cursor: String?
            var seen = Set<String>()
            var ids = Set<String>()
            var result: [SessionAttachment] = []
            var created: [String: Date] = [:]
            repeat {
                let page = try await service.attachments(projectID: projectID, cursor: cursor)
                guard current() else { return }
                guard page.files.allSatisfy(scope.drafts.owns) else { throw ServiceError.forbidden }
                for file in page.files where ids.insert(file.id).inserted {
                    result.append(file)
                    created[file.id] = page.createdAt[file.id]
                }
                cursor = page.nextCursor
                if let cursor, !seen.insert(cursor).inserted { throw ServiceError.invalidResponse }
                files = result
                dates = created
            } while cursor != nil
        } catch {
            guard current() else { return }
            failure = scope.explain(error, fallback: "暂时无法读取文件。")
        }
    }
}

enum FileDraftError: Error { case pending }

extension SessionScope {
    /// Revalidate both IDs, then read and update the latest draft without suspending.
    func stage(_ file: SessionAttachment, session: SessionSummary?, project: SessionProject?) async throws {
        let owner = scoped(projectID: project?.id)
        guard let files = service as? any AttachmentServing, project?.available != false,
              owner.drafts.owns(file) else { throw ServiceError.forbidden }
        if let session {
            let current = try await service.session(id: session.id)
            guard current.id == session.id, current.projectID == session.projectID, session.projectID == project?.id
            else { throw ServiceError.forbidden }
        }
        try Task.checkCancellation()
        guard owner.drafts.isCurrent,
              try await files.attachment(fileID: file.id, projectID: project?.id) == file
        else { throw ServiceError.forbidden }
        try Task.checkCancellation()
        var draft = try owner.drafts.load(session?.id)
        guard draft.pending == nil else { throw FileDraftError.pending }
        guard !draft.attachments.contains(where: { $0.id == file.id }) else { return }
        draft.attachments.append(file)
        draft.edit()
        try owner.drafts.save(draft, for: session?.id)
    }
}
