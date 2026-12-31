#if os(iOS)
import AVFoundation
import PhotosUI
import SwiftUI
import TalosModels
import TalosUI
import UniformTypeIdentifiers

struct SessionAttachmentButton: View {
    let store: ConversationStore
    @Binding var showingCamera: Bool
    var showPlugins: (() -> Void)?
    @State private var cameraDenied = false
    @Environment(\.openURL) private var openURL
    @State private var showPhotos = false
    @State private var photos: [PhotosPickerItem] = []
    @State private var showDocuments = false
    @State private var showExisting = false
    @State private var selectionFailed = false
    @Environment(\.locale) private var locale

    private var kinds: [String] { store.scope.service is any AttachmentServing ? store.attachmentKinds : [] }
    private var idle: Bool { store.snapshot?.activeTurnID == nil }

    var body: some View {
        Menu {
            SessionAttachmentChoices(
                kinds: kinds, goal: idle && store.canStart(.goal), loop: idle && store.canStart(.loop),
                selectedMode: store.draft.mode, showPlugins: showPlugins, select: openChoice
            )
        } label: {
            Image(systemName: "plus").foregroundStyle(TalosPalette.ink).font(.title3).frame(width: 44, height: 44)
        }
        .menuOrder(.fixed)
        .disabled(store.sending || (kinds.isEmpty && showPlugins == nil &&
                                   !(idle && (store.canStart(.goal) || store.canStart(.loop)))))
        .accessibilityLabel("添加")
        .accessibilityIdentifier("session.mode")
        .fullScreenCover(isPresented: $showingCamera) {
            SessionCamera { image in
                showingCamera = false
                guard let image else { return }
                addPhoto { image.jpegData(compressionQuality: 0.9) }
            }
            .ignoresSafeArea()
        }
        .alert("无法使用相机", isPresented: $cameraDenied) {
            Button("设置") {
                if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
            }
            Button("关闭", role: .cancel) {}
        } message: {
            Text("请在系统设置中允许 Talos 使用相机。")
        }
        .sheet(isPresented: $showExisting) { SessionFilePicker(store: store) }
        .photosPicker(isPresented: $showPhotos, selection: $photos, selectionBehavior: .ordered,
                      matching: .images, preferredItemEncoding: .current)
        .onChange(of: photos) { _, selected in
            guard !selected.isEmpty else { return }
            photos = []
            for photo in selected {
                addPhoto { try await photo.loadTransferable(type: Data.self) }
            }
        }
        .fileImporter(isPresented: $showDocuments, allowedContentTypes: kinds.contains("file") ? [.data] : [.image], allowsMultipleSelection: true) { result in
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

    private func openChoice(_ choice: SessionAttachmentChoice) {
        guard store.scope.drafts.isCurrent, !store.sending else { return }
        switch choice {
        case .camera: Task { await openCamera() }
        case .photo: showPhotos = true
        case .document: showDocuments = true
        case .existing: showExisting = true
        case .mode(let mode): if idle { store.selectMode(mode) }
        }
    }

    private func openCamera() async {
        guard UIImagePickerController.isSourceTypeAvailable(.camera) else { return }
        let granted = await AVCaptureDevice.requestAccess(for: .video)
        guard store.scope.drafts.isCurrent, !store.sending, kinds.contains("image") else { return }
        if granted { showingCamera = true }
        else { cameraDenied = true }
    }

    private func addPhoto(_ load: @escaping @Sendable () async throws -> Data?) {
        let label = talosLocalized("照片", locale: locale) + "-" + String(UUID().uuidString.prefix(8))
        store.uploads.add(name: label, to: store, requiredKind: "image") {
            let data = try await load()
            try Task.checkCancellation()
            return try PhotoAttachment.prepare(label: label, data: data)
        }
    }
}

private struct SessionCamera: UIViewControllerRepresentable {
    let finish: (UIImage?) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(finish: finish) }

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIImagePickerController, context: Context) {}

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let finish: (UIImage?) -> Void

        init(finish: @escaping (UIImage?) -> Void) { self.finish = finish }

        func imagePickerControllerDidCancel(_ picker: UIImagePickerController) { finish(nil) }

        func imagePickerController(_ picker: UIImagePickerController,
                                   didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
            finish(info[.originalImage] as? UIImage)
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
