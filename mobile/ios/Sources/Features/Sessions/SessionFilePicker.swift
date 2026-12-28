#if os(iOS)
import PhotosUI
import SwiftUI
import TalosModels
import TalosUI
import UniformTypeIdentifiers

struct SessionAttachmentButton: View {
    let store: ConversationStore
    @State private var showChoices = false
    @State private var choice: SessionAttachmentChoice?
    @State private var showPhotos = false
    @State private var photos: [PhotosPickerItem] = []
    @State private var showDocuments = false
    @State private var showExisting = false
    @State private var selectionFailed = false
    @Environment(\.locale) private var locale

    private var kinds: [String] { store.scope.service is any AttachmentServing ? store.attachmentKinds : [] }
    private var idle: Bool { store.snapshot?.activeTurnID == nil }

    var body: some View {
        Button { showChoices = true } label: {
            Image(systemName: "plus").foregroundStyle(TalosPalette.ink).font(.title3).frame(width: 44, height: 44)
        }
        .disabled(store.sending || (kinds.isEmpty && !(idle && (store.canStart(.goal) || store.canStart(.loop)))))
        .accessibilityLabel("添加")
        .accessibilityIdentifier("session.mode")
        .sheet(isPresented: $showChoices, onDismiss: openChoice) {
            SessionAttachmentChoices(kinds: kinds, goal: idle && store.canStart(.goal),
                                     loop: idle && store.canStart(.loop), selectedMode: store.draft.mode) { selected in
                choice = selected
                showChoices = false
            }
        }
        .sheet(isPresented: $showExisting) { SessionFilePicker(store: store) }
        .photosPicker(isPresented: $showPhotos, selection: $photos, selectionBehavior: .ordered,
                      matching: .images, preferredItemEncoding: .current)
        .onChange(of: photos) { _, selected in
            guard !selected.isEmpty else { return }
            photos = []
            for photo in selected { addPhoto(photo) }
        }
        .fileImporter(isPresented: $showDocuments, allowedContentTypes: [.data], allowsMultipleSelection: true) { result in
            switch result {
            case .success(let urls):
                for url in urls {
                    let name = url.lastPathComponent
                    let cameraImage = ["heic", "heif", "avif"].contains(url.pathExtension.lowercased())
                    let image = cameraImage || UTType(filenameExtension: url.pathExtension)?.conforms(to: .image) == true
                    store.uploads.add(name: name, to: store, requiredKind: image ? "image" : "file") {
                        guard url.startAccessingSecurityScopedResource() else { throw ServiceError.forbidden }
                        defer { url.stopAccessingSecurityScopedResource() }
                        let data = try Data(contentsOf: url, options: .mappedIfSafe)
                        if cameraImage {
                            return try PhotoAttachment.prepare(label: url.deletingPathExtension().lastPathComponent,
                                                               data: data)
                        }
                        return (name, data)
                    }
                }
            case .failure: selectionFailed = true
            }
        }
        .alert("无法读取所选文件。", isPresented: $selectionFailed) {
            Button("关闭", role: .cancel) {}
        }
    }

    private func addPhoto(_ photo: PhotosPickerItem) {
        let label = talosLocalized("照片", locale: locale) + "-" + String(UUID().uuidString.prefix(8))
        store.uploads.add(name: label, to: store, requiredKind: "image") {
            let data = try await photo.loadTransferable(type: Data.self)
            try Task.checkCancellation()
            return try PhotoAttachment.prepare(label: label, data: data)
        }
    }

    private func openChoice() {
        defer { choice = nil }
        guard store.scope.drafts.isCurrent, !store.sending else { return }
        switch choice {
        case .photo: showPhotos = true
        case .document: showDocuments = true
        case .existing: showExisting = true
        case .goal: store.selectMode(.goal)
        case .loop: store.selectMode(.loop)
        case nil: break
        }
    }
}

struct SessionFilePicker: View {
    let store: ConversationStore
    @Environment(\.dismiss) private var dismiss
    @State private var selected: [SessionAttachment] = []

    var body: some View {
        NavigationStack {
            FileRows(scope: store.scope, projectID: store.projectID, kinds: store.attachmentKinds,
                     selected: selected + store.draft.attachments) { file in
                guard !store.draft.attachments.contains(file) else { return }
                if selected.contains(file) { selected.removeAll { $0.id == file.id } }
                else { selected.append(file) }
            }
            .navigationTitle("已有文件")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("关闭") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("添加") {
                        for file in selected { store.attach(file) }
                        dismiss()
                    }
                    .disabled(selected.isEmpty || store.sending ||
                              !selected.allSatisfy { store.attachmentKinds.contains($0.kind) })
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationBackground(TalosPalette.panel).presentationCornerRadius(30)
    }
}
#endif
