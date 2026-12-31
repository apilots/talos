#if os(iOS)
import PhotosUI
import SwiftUI
import TalosModels
import TalosUI

struct TeamAvatarEditor: View {
    let store: TeamStore
    let team: AgentTeam
    let owner: AgentMember?
    let save: (AgentAvatar, Data?) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var type
    @State private var selection: AvatarSelection
    @State private var uploaded: Data?
    @State private var photo: PhotosPickerItem?
    @State private var failure: String?
    @State private var preview = true
    @State private var mode = "state"
    @State private var track = "idle"
    @State private var replay = 0
    @State private var gestureIndex = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let options = AvatarMotion.shared

    init(store: TeamStore, team: AgentTeam, owner: AgentMember?, value: AgentAvatar, uploaded: Data?,
         save: @escaping (AgentAvatar, Data?) -> Void) {
        self.store = store
        self.team = team
        self.owner = owner
        self.save = save
        _selection = State(initialValue: AvatarSelection(value))
        _uploaded = State(initialValue: uploaded)
    }

    var body: some View {
        NavigationStack {
            VStack(spacing: 10) {
                Picker("选择头像", selection: $selection.tab) {
                    Text("形状").tag(AvatarSelection.Tab.shape)
                    Text("角色").tag(AvatarSelection.Tab.character)
                    Text("上传").tag(AvatarSelection.Tab.upload)
                }.pickerStyle(.segmented)
                if let value = selection.value {
                    if selection.tab == .upload {
                        TeamAvatar(avatar: value, size: 112, owner: owner, uploaded: uploaded, track: "idle")
                    } else {
                        Button {
                            guard !options.gestures.isEmpty else { return }
                            mode = "gesture"
                            track = "gesture-" + options.gestures[gestureIndex % options.gestures.count]
                            gestureIndex += 1
                        } label: {
                            TeamAvatar(avatar: value, size: 112, owner: owner, track: track)
                                .id(replay)
                        }
                        .buttonStyle(.plain)
                        .disabled(reduceMotion)
                        .accessibilityLabel("预览动效")
                        .accessibilityIdentifier("teams.avatar.play")
                    }
                }
                ScrollView {
                    VStack(spacing: 14) {
                        if selection.tab != .upload {
                            DisclosureGroup(isExpanded: $preview) {
                                previewControls
                            } label: {
                                Text("预览动效").accessibilityIdentifier("teams.avatar.preview")
                            }
                            .onChange(of: preview) { resetPreview() }
                            Divider()
                        }
                        switch selection.tab {
                        case .shape: shapeControls
                        case .character:
                            grid(options.characters, kind: "character", selected: selection.character,
                                 width: 72, choose: { selection.character = $0 }) { name in
                                VStack {
                                    thumbnail(.preset(shape: name, color: "ink"), size: 54)
                                    Text(AvatarSelection.label(name)).font(.caption)
                                }.padding(.vertical, 6)
                            }
                        case .upload: uploadControls
                        }
                    }.padding(.vertical, 4)
                }
            }
            .padding(.horizontal, 18)
            .navigationTitle("选择头像").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("取消") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") {
                        if let value = selection.value {
                            save(value, selection.tab == .upload ? uploaded : nil)
                            dismiss()
                        }
                    }
                    .disabled(selection.value == nil || photo != nil || !store.ready)
                    .accessibilityIdentifier("teams.avatar.done")
                }
            }
            .onChange(of: selection.tab) { resetPreview() }
            .task(id: photo) { if let photo { await upload(photo) } }
        }
    }

    private func resetPreview() {
        mode = "state"
        track = "idle"
    }

    private var previewControls: some View {
        VStack(spacing: 10) {
            Picker("预览动效", selection: $mode) {
                Text("执行状态").tag("state")
                Text("表情").tag("face")
                Text("动作").tag("gesture")
            }
            .pickerStyle(.segmented)
            .onChange(of: mode) {
                if mode == "gesture", track.hasPrefix("gesture-") { return }
                track = mode == "face" ? "face-natural" : "idle"
            }
            let keys = mode == "state" ? options.states : mode == "face" ? options.faces : options.gestures
            let prefix = mode == "state" ? "" : mode + "-"
            grid(keys, kind: mode, selected: String(track.dropFirst(prefix.count)), width: 64, choose: { name in
                let next = prefix + name
                if next == track { replay += 1 }
                track = next
            }) { name in
                Text(AvatarSelection.label(name)).font(.footnote)
            }
            Text("只保存头像外观，表情和动作会跟随实际任务状态。")
                .font(.caption).foregroundStyle(.secondary)
        }.padding(.top, 10)
    }

    @ViewBuilder private var shapeControls: some View {
        grid(AvatarSelection.featured.map(\.shape), kind: "featured", selected: selection.featuredName, width: 52,
             choose: { selection.applyFeatured($0) }) { name in
            if let item = AvatarSelection.featured.first(where: { $0.shape == name }) {
                thumbnail(.preset(shape: name, color: item.color, material: item.material), size: 44)
            }
        }
        grid(options.materials, kind: "material", selected: selection.material ?? "flat", width: 54,
             choose: { selection.material = $0 }) { name in Text(AvatarSelection.label(name)).font(.footnote) }
        grid(options.shapes, kind: "shape", selected: selection.shape, width: 51, choose: { selection.shape = $0 }) { name in
            thumbnail(.preset(shape: name, color: selection.color, material: selection.material), size: 40)
        }
        grid(options.colors, kind: "color", selected: selection.color, width: 44, choose: { selection.color = $0 }) { name in
            Circle().fill(Color(avatarHex: AvatarSelection.palette[name] ?? "#21212b")).frame(width: 26, height: 26)
        }
    }

    private func thumbnail(_ value: AgentAvatar, size: CGFloat) -> some View {
        TeamAvatar(avatar: value, size: size, thumbnail: true)
    }

    private func grid<Content: View>(_ names: [String], kind: String, selected: String?, width: CGFloat,
                                     choose: @escaping (String) -> Void,
                                     @ViewBuilder content: @escaping (String) -> Content) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: type.isAccessibilitySize ? max(100, width) : width), spacing: 5)]) {
            ForEach(names, id: \.self) { name in
                Button { choose(name) } label: {
                    content(name)
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .background(selected == name ? Color.primary.opacity(0.08) : .clear, in: RoundedRectangle(cornerRadius: 12))
                        .overlay(RoundedRectangle(cornerRadius: 12).stroke(selected == name ? Color.primary : .clear))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text(AvatarSelection.label(name)))
                .accessibilityAddTraits(selected == name ? .isSelected : [])
                .accessibilityIdentifier("teams.avatar.\(kind).\(name)")
            }
        }
    }

    private var uploadControls: some View {
        VStack {
            PhotosPicker(selection: $photo, matching: .images, preferredItemEncoding: .compatible) {
                Label("上传图片", systemImage: "photo").frame(minHeight: 44)
            }.disabled(photo != nil || !store.ready)
            Text("PNG、JPEG 或 WebP，最大 2 MB").font(.footnote).foregroundStyle(.secondary)
            if photo != nil { ProgressView() }
            if let failure { Text(LocalizedStringKey(failure)).foregroundStyle(.orange) }
        }
    }

    private func upload(_ item: PhotosPickerItem) async {
        failure = nil
        defer { if photo == item { photo = nil } }
        do {
            guard let data = try await item.loadTransferable(type: Data.self),
                  let filename = AvatarSelection.filename(data) else {
                failure = "请选择不超过 2 MB 的 PNG、JPEG 或 WebP 图片。"
                return
            }
            guard store.current, let files = store.sessions as? any AttachmentServing else { throw ServiceError.unavailable }
            let file = try await files.uploadAttachment(filename: filename, data: data, projectID: nil, progress: nil)
            guard store.current, file.computerID == team.nodeID, owner == nil || owner?.userID == file.userID,
                  file.projectID == nil, file.isImage, !file.id.isEmpty else { throw ServiceError.invalidResponse }
            selection.image = .image(fileID: file.id)
            uploaded = data
        } catch {
            guard !Task.isCancelled else { return }
            failure = store.explain(error, "无法上传头像，请重试。")
        }
    }
}
#endif
