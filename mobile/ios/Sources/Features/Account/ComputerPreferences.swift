#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

struct ComputerMenu: View {
    let account: AccountCoordinator
    let store: SettingsStore

    var body: some View {
        Menu {
            ForEach(account.computers) { computer in
                Button {
                    store.select(computer)
                } label: {
                    if !computer.available {
                        Text("\(computer.name) 已离线")
                    } else if computer.id == store.computer.id {
                        Label(computer.name, systemImage: "checkmark")
                    } else {
                        Text(computer.name)
                    }
                }
                .disabled(!computer.available || account.directoryError || account.isRefreshing)
            }
            Button("刷新电脑列表") {
                account.refreshHosts()
                store.select(store.computer)
            }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "laptopcomputer").accessibilityHidden(true)
                Text(verbatim: store.computer.name).lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").font(.caption2).accessibilityHidden(true)
            }
            .font(.subheadline.weight(.medium))
            .foregroundStyle(TalosPalette.dim)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .disabled(store.saving)
        .accessibilityIdentifier("settings.computer")
    }
}

extension SessionMessageSendPolicy {
    var title: LocalizedStringKey { self == .queue ? "排队发送" : "引导当前任务" }
    var explanation: LocalizedStringKey {
        self == .queue ? "等当前任务结束后再发送" : "把新消息补充给正在运行的任务"
    }
}

struct FollowUpView: View {
    let account: AccountCoordinator
    let store: SettingsStore

    var body: some View {
        List {
            Section {
                switch store.policy {
                case .loading: ProgressView()
                case .failed: Text("无法读取电脑设置")
                case .denied: Text("没有权限管理这台电脑的设置。")
                case .loaded(let current):
                    ForEach(SessionMessageSendPolicy.allCases, id: \.self) { choice in
                        Button {
                            Task { await store.update(choice) }
                        } label: {
                            HStack {
                                Image(systemName: choice == .queue ? SessionIcons.queue : "paperplane")
                                VStack(alignment: .leading, spacing: 6) {
                                    Text(choice.title).foregroundStyle(TalosPalette.ink)
                                    Text(choice.explanation).font(.footnote).foregroundStyle(TalosPalette.muted)
                                }
                                Spacer()
                                if choice == current { Image(systemName: "checkmark") }
                            }
                            .contentShape(Rectangle())
                        }
                        .accessibilityAddTraits(choice == current ? .isSelected : [])
                        .accessibilityIdentifier("settings.policy." + choice.rawValue)
                        .disabled(store.saving || store.unconfirmed)
                    }
                    if store.saving { ProgressView("正在确认设置") }
                    if store.unconfirmed { Text("无法确认更改，请重新读取电脑设置。") }
                }
            } header: {
                Text("\(store.computer.name) · 普通会话和项目会话").textCase(nil)
            }
            .listRowBackground(TalosPalette.panel)
            Button("重新读取设置") { store.select(store.computer) }.disabled(store.saving)
        }
        .preferencesStyle()
        .navigationTitle("运行时追加消息")
        .task(id: account.sessionReady ? store.revision : nil) {
            if account.sessionReady { await store.loadPolicy() }
        }
    }
}

struct InstructionsView: View {
    let account: AccountCoordinator
    let store: SettingsStore

    var body: some View {
        List {
            Section {
                switch store.identity {
                case .loading: ProgressView()
                case .failed: Text("无法读取工作区指令")
                case .denied: Text("没有权限读取工作区指令。")
                case .loaded(let identity):
                    Text(verbatim: identity.path).font(.footnote).foregroundStyle(TalosPalette.muted)
                    if let text = identity.content, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Text(verbatim: text).textSelection(.enabled)
                    } else {
                        Text("尚未设置工作区指令")
                    }
                }
            } header: {
                Text(store.computer.name).textCase(nil)
            } footer: {
                Text("仅供查看，请在 Talos Desktop 中编辑。")
            }
            .listRowBackground(TalosPalette.panel)
            Button("重新读取设置") { store.select(store.computer) }
        }
        .preferencesStyle()
        .navigationTitle("工作区指令")
        .task(id: account.sessionReady ? store.revision : nil) {
            if account.sessionReady { await store.loadIdentity() }
        }
    }
}
#endif
