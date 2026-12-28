import Foundation
import Observation
import TalosModels

/// Only server references are persisted. Picked bytes and retry handles belong to this composer.
@MainActor @Observable
final class AttachmentUploads {
    typealias Source = @Sendable () async throws -> (name: String, bytes: Data)

    struct Item: Identifiable {
        let id: UUID
        let name: String
        let requiredKind: String?
        let source: Source
        var attempt = UUID()
        var progress: Double?
        var failure: String?
    }

    private(set) var items: [Item] = []
    @ObservationIgnored private var tasks: [UUID: Task<Void, Never>] = [:]

    func add(name: String, to store: ConversationStore, requiredKind: String? = nil,
             source: @escaping Source) {
        guard !store.sending, store.scope.drafts.isCurrent,
              store.scope.service is any AttachmentServing else { return }
        let item = Item(id: UUID(), name: name, requiredKind: requiredKind, source: source)
        items.append(item)
        advance(in: store)
    }

    func remove(_ id: UUID, in store: ConversationStore) {
        tasks.removeValue(forKey: id)?.cancel()
        items.removeAll { $0.id == id }
        // A picker can finish loading long after cancellation. Do not hold up later items.
        if store.scope.drafts.isCurrent { advance(in: store) }
    }

    func cancelAll() {
        for task in tasks.values { task.cancel() }
        tasks.removeAll()
        items.removeAll()
    }

    func retry(_ id: UUID, in store: ConversationStore) {
        guard !store.sending, store.scope.drafts.isCurrent,
              let index = items.firstIndex(where: { $0.id == id }), items[index].failure != nil else { return }
        items[index].attempt = UUID()
        items[index].progress = nil
        items[index].failure = nil
        advance(in: store)
    }

    // Load one picker item at a time to bound memory and preserve selection order.
    private func advance(in store: ConversationStore) {
        guard tasks.isEmpty, let item = items.first(where: { $0.failure == nil }) else { return }
        guard let service = store.scope.service as? any AttachmentServing else { return }
        let scope = store.scope
        let projectID = store.projectID
        tasks[item.id] = Task { [weak self, weak store] in
            defer {
                self?.tasks[item.id] = nil
                if let store, scope.drafts.isCurrent { self?.advance(in: store) }
            }
            var fallback = "无法读取所选文件。"
            do {
                try Task.checkCancellation()
                guard scope.drafts.isCurrent, store != nil else { return }
                let file = try await item.source()
                try Task.checkCancellation()
                guard scope.drafts.isCurrent, store != nil else { return }
                // The model can change while Photos loads an iCloud asset or before a retry.
                if let kind = item.requiredKind, store?.attachmentKinds.contains(kind) != true {
                    fallback = "当前模型不支持这些附件，请切换模型或移除附件。"
                    throw ServiceError.invalidRequest
                }
                fallback = "上传失败"
                let reference = try await service.uploadAttachment(filename: file.name, data: file.bytes,
                                                                   projectID: projectID) { [weak self] sent, total in
                    guard total > 0 else { return }
                    Task { @MainActor in
                        guard let self, let index = self.items.firstIndex(where: { $0.attempt == item.attempt }),
                              self.items[index].failure == nil else { return }
                        self.items[index].progress = min(1, max(0, Double(sent) / Double(total)))
                    }
                }
                try Task.checkCancellation()
                guard scope.drafts.owns(reference), reference.projectID == projectID else { throw ServiceError.forbidden }
                guard let self, self.items.contains(where: { $0.attempt == item.attempt }) else { return }
                self.items.removeAll { $0.id == item.id }
                store?.attach(reference)
            } catch {
                guard !Task.isCancelled, scope.drafts.isCurrent, let self,
                      let index = self.items.firstIndex(where: { $0.attempt == item.attempt }) else { return }
                self.items[index].failure = scope.explain(error, fallback: fallback)
            }
        }
    }
}
