#if os(iOS)
import SwiftUI
import TalosUI
import TalosModels

public extension View {
    func talosLanguage() -> some View { modifier(LanguagePreference()) }
}

private struct LanguagePreference: ViewModifier {
    @AppStorage(AppLanguage.storageKey) private var language = AppLanguage.system

    func body(content: Content) -> some View {
        content.environment(\.locale, language.locale())
    }
}

private extension AppLanguage {
    var title: Text {
        switch self {
        case .system: Text("跟随系统")
        case .simplifiedChinese: Text(verbatim: "简体中文")
        case .english: Text(verbatim: "English")
        }
    }
}

@MainActor
struct SettingsView: View {
    let account: AccountCoordinator
    let serviceName: String
    let store: SettingsStore
    @Environment(\.dismiss) private var dismiss
    @AppStorage(PhoneAppearance.storageKey) private var appearance = PhoneAppearance.system
    @AppStorage(AppLanguage.storageKey) private var language = AppLanguage.system

    @Environment(\.dynamicTypeSize) private var type

    var body: some View {
        AccountPage(title: talosLocalized("设置", locale: language.locale())) {
            sectionTitle("本机")
            AccountGroup {
                NavigationLink {
                    AppearanceSettingsView()
                } label: {
                    AccountRow("外观", icon: "moon") { Text(appearance.title) }
                }
                .accessibilityIdentifier("settings.appearance")
                AccountDivider()
                NavigationLink {
                    LanguageSettingsView()
                } label: {
                    AccountRow("语言", icon: "globe") { language.title }
                }
                .accessibilityIdentifier("settings.language")
            }

            let layout = type.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
                : AnyLayout(HStackLayout(spacing: 8))
            layout {
                Text("电脑设置").layoutPriority(1)
                if !type.isAccessibilitySize { Spacer(minLength: 0) }
                ComputerMenu(account: account, store: store)
            }
            .font(.subheadline.weight(.medium))
            .foregroundStyle(TalosPalette.muted)
            .padding(.horizontal, 2)
            .padding(.top, 13)

            AccountGroup {
                NavigationLink {
                    FollowUpView(account: account, store: store)
                } label: {
                    AccountRow("运行时追加消息", icon: "plus.message") {
                        switch store.policy {
                        case .loading: ProgressView()
                        case .denied: Text("无权限")
                        case .failed: Text("暂不可用")
                        case .loaded(let policy): Text(policy.title)
                        }
                    }
                }
                .accessibilityIdentifier("settings.followUp")
                AccountDivider()
                NavigationLink {
                    InstructionsView(account: account, store: store)
                } label: {
                    AccountRow("工作区指令", icon: "note.text") { Text("只读") }
                }
                .accessibilityIdentifier("settings.instructions")
            }

            if let user = account.credential?.account {
                sectionTitle("账号")
                AccountGroup {
                    ServiceLink(account: account, serviceName: serviceName)
                    AccountDivider()
                    Button { dismiss() } label: {
                        AccountRow("个人中心", icon: "person.crop.circle") { Text(verbatim: user.username) }
                    }
                    .accessibilityIdentifier("settings.profile")
                }
            }
        }
        .task(id: account.sessionReady ? store.revision : nil) {
            guard account.sessionReady else { return }
            account.refreshHosts()
            await store.loadPolicy()
        }
    }

    private func sectionTitle(_ title: LocalizedStringKey) -> some View {
        Text(title).font(.subheadline.weight(.medium)).foregroundStyle(TalosPalette.muted)
            .padding(.horizontal, 2).padding(.top, 23).padding(.bottom, 11)
            .accessibilityAddTraits(.isHeader)
    }
}

public struct LanguageSettingsView: View {
    @AppStorage(AppLanguage.storageKey) private var language = AppLanguage.system

    public init() {}

    public var body: some View {
        List(AppLanguage.allCases, id: \.self) { option in
            Button {
                language = option
            } label: {
                HStack {
                    option.title.foregroundStyle(TalosPalette.ink)
                    Spacer()
                    if language == option {
                        Image(systemName: "checkmark").accessibilityHidden(true)
                    }
                }
                .contentShape(Rectangle())
            }
            .accessibilityAddTraits(language == option ? .isSelected : [])
            .accessibilityIdentifier("settings.language.\(option.rawValue)")
            .listRowBackground(TalosPalette.panel)
        }
        .preferencesStyle()
        .navigationTitle(Text(verbatim: talosLocalized("语言", locale: language.locale())))
    }
}

extension View {
    func preferencesStyle() -> some View {
        environment(\.defaultMinListRowHeight, 60)
            .scrollContentBackground(.hidden)
            .background(TalosPalette.base)
            .navigationBarTitleDisplayMode(.inline)
            .tint(TalosPalette.blue)
    }
}
#endif
