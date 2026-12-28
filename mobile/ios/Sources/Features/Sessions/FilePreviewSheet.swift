#if os(iOS)
import ExecutionFeature
import ImageIO
import SwiftUI
import TalosModels
import TalosUI

struct FileDestination {
    let session: SessionSummary?
    let project: SessionProject?
}

struct FilePreviewSheet: View {
    let scope: SessionScope
    let projectID: String?
    let target: FilePreviewTarget
    var insert: ((FileDestination) -> Void)? = nil
    @Environment(\.dismiss) private var dismiss
    @State private var file: SessionAttachment?
    @State private var preview: AttachmentPreview?
    @State private var failure: String?
    @State private var revision = 0

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: 14) {
                if let file { FileLabel(file: file) }
                Text(verbatim: scope.computerName).font(.footnote).foregroundStyle(TalosPalette.muted)
                ScrollView {
                    if let preview {
                        content(preview)
                    } else if let failure {
                        Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.gold)
                        Button("重试") { revision += 1 }.frame(minHeight: 44)
                    } else {
                        ProgressView()
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                if let file, let insert, preview != nil {
                    NavigationLink {
                        FileDestinationPicker(scope: scope, file: file, insert: insert)
                    } label: {
                        HStack(spacing: 13) {
                            Label("在对话中引用", systemImage: "at")
                            Spacer()
                            Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
                        }
                        .font(.callout.weight(.medium))
                        .frame(minHeight: 57).contentShape(Rectangle())
                        .overlay(alignment: .top) { TalosPalette.line.frame(height: 1) }
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 22).padding(.vertical, 14).privacySensitive()
            .foregroundStyle(TalosPalette.ink).background(TalosPalette.panel.ignoresSafeArea())
            .navigationTitle("文件预览").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("关闭") { dismiss() } } }
            .task(id: revision) { if preview == nil { await load() } }
        }
        .presentationBackground(TalosPalette.panel).presentationCornerRadius(30)
    }

    @ViewBuilder private func content(_ preview: AttachmentPreview) -> some View {
        switch preview {
        case .text(let text):
            if let file, file.isMarkdown {
                AssistantMarkdown(text).equatable().frame(maxWidth: .infinity, alignment: .leading)
            } else {
                Text(verbatim: text).font(.subheadline).lineSpacing(7)
                    .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }
        case .image(let bytes):
            if let source = CGImageSourceCreateWithData(bytes as CFData, nil),
               let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                   kCGImageSourceCreateThumbnailFromImageAlways: true,
                   kCGImageSourceCreateThumbnailWithTransform: true,
                   kCGImageSourceThumbnailMaxPixelSize: 2048
               ] as CFDictionary) {
                Image(decorative: image, scale: 1).resizable().scaledToFit()
            } else { Text("暂不支持预览此文件。") }
        case .unsupported: Text("暂不支持预览此文件。")
        case .tooLarge: Text("文件过大，无法在本机预览。")
        }
    }

    private func load() async {
        failure = nil
        file = nil
        let owner = scope.scoped(projectID: projectID)
        do {
            guard let service = scope.service as? any AttachmentPreviewServing,
                  owner.drafts.isCurrent else { throw ServiceError.invalidRequest }
            let value = try await service.attachment(fileID: target.id, projectID: projectID)
            try Task.checkCancellation()
            guard value.id == target.id, owner.drafts.owns(value) else { throw ServiceError.forbidden }
            file = value
            let result = try await service.preview(value, projectID: projectID)
            guard !Task.isCancelled, owner.drafts.isCurrent else { return }
            preview = result
        } catch {
            guard !Task.isCancelled, owner.drafts.isCurrent else { return }
            switch error as? ServiceError {
            case .server(code: "previewExpired"), .server(code: "resourceNotFound"):
                failure = "文件不可用或预览已过期，请重试。"
            default: failure = scope.explain(error, fallback: "暂时无法读取文件。")
            }
        }
    }
}

private struct FileDestinationPicker: View {
    let scope: SessionScope
    let file: SessionAttachment
    let insert: (FileDestination) -> Void
    @State private var store: SessionListStore
    @State private var failure: String?
    @State private var destination: FileDestination?
    @State private var revision = 0

    init(scope: SessionScope, file: SessionAttachment, insert: @escaping (FileDestination) -> Void) {
        self.scope = scope
        self.file = file
        self.insert = insert
        _store = State(initialValue: SessionListStore(scope: scope))
    }

    var body: some View {
        List {
            if let failure {
                Text(LocalizedStringKey(failure)).foregroundStyle(TalosPalette.gold)
                Button("重试") { revision += 1 }
            }
            if file.projectID == nil {
                Button("新建普通会话") { destination = FileDestination(session: nil, project: nil) }
            }
            ForEach(store.projects.filter { $0.available && file.matches(projectID: $0.id) }) { project in
                Button("新建项目会话 · \(project.name)") { destination = FileDestination(session: nil, project: project) }
            }
            ForEach(store.sessions.filter { file.matches(projectID: $0.projectID) }) { session in
                let project = store.owner(of: session)
                Button { destination = FileDestination(session: session, project: project) } label: {
                    VStack(alignment: .leading) {
                        Text(verbatim: session.title)
                        if let project { Text(verbatim: project.name).font(.footnote).foregroundStyle(.secondary) }
                    }
                }
                .disabled(project?.available == false)
            }
            if store.loading || destination != nil { ProgressView() }
            if let error = store.failure {
                Text(LocalizedStringKey(error))
                Button("重试") { revision += 1 }
            } else if store.nextCursor != nil {
                Button("加载更多") { Task { await store.reload(more: true) } }
            }
        }
        .listStyle(.plain).scrollContentBackground(.hidden)
        .background(TalosPalette.panel.ignoresSafeArea())
        .environment(\.defaultMinListRowHeight, 57)
        .tint(TalosPalette.ink)
        .disabled(destination != nil)
        .navigationTitle("引用到会话")
        .task(id: revision) {
            failure = nil
            await store.loadProjects()
            await store.reload()
            if let id = file.projectID, !store.projects.contains(where: { $0.id == id && $0.available }) {
                failure = "暂时无法获取项目。"
            }
        }
        .task(id: destination != nil) {
            guard let destination else { return }
            do {
                try await scope.stage(file, session: destination.session, project: destination.project)
                insert(destination)
            } catch {
                guard !Task.isCancelled, scope.drafts.isCurrent else { return }
                self.destination = nil
                failure = error is FileDraftError ? "请先确认上次发送结果。" :
                    scope.explain(error, fallback: "无法添加到草稿，请重试。")
            }
        }
    }
}
#endif
