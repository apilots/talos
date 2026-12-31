#if os(iOS)
import TalosUI
import SwiftUI

@MainActor
struct AuthorizationView: View {
    let account: AccountCoordinator
    let serviceName: String
    let open: (URL) async -> Bool
    let onLogout: () -> Void

    @State private var registering = false
    @ScaledMetric(relativeTo: .largeTitle) private var brandSize: CGFloat = 38

    var body: some View {
        StartupScreen {
            if account.phase == .waiting || account.phase == .failure(.denied) || account.phase == .failure(.expired) {
                HStack {
                    Button { account.cancelLogin() } label: {
                        Image(systemName: "chevron.backward")
                            .font(.title3)
                            .frame(width: 44, height: 44)
                            .background(TalosPalette.light, in: Circle())
                    }
                    .accessibilityLabel(account.phase == .waiting ? Text("取消登录") : Text("返回登录"))
                    Spacer()
                }
                .frame(minHeight: 52)
                .padding(.horizontal, -7)
            }
            Spacer(minLength: 30)
            content
            Spacer(minLength: 30)
            VStack(spacing: 5) { actions }
                .padding(.top, 14)
        }
    }

    @ViewBuilder private var content: some View {
        switch account.phase {
        case .signedOut:
            TalosPortrait(size: 99, cornerRadius: 26)
                .overlay(RoundedRectangle(cornerRadius: 26).stroke(TalosPalette.line, lineWidth: 1))
                .shadow(color: .black.opacity(0.13), radius: 15, y: 10)
            Text("Talos").font(.system(size: brandSize, weight: .semibold))
                .tracking(-1.5).frame(minHeight: 55).padding(.top, 15)
                .accessibilityAddTraits(.isHeader)
            Text("连接你的电脑，继续上次的工作。")
                .foregroundStyle(TalosPalette.muted).frame(minHeight: 25).padding(.top, 2)
            if account.localLogoutOnly {
                Text("本机已退出，服务端退出状态未确认。").font(.footnote).padding(.top, 16)
            }
        case .waiting:
            StartupHero(symbol: "arrow.up.right.square", badge: "key",
                        title: registering ? "在浏览器中创建账号" : "在浏览器中确认登录",
                        detail: "请核对授权码。完成 Talos Cloud 授权后，返回这里继续。")
            if let attempt = account.attempt {
                Text(verbatim: attempt.userCode)
                    .font(.title2.monospaced().weight(.medium))
                    .textSelection(.enabled).padding(.top, 26)
            }
            if account.browserFailed {
                Text("未能打开浏览器，请重试。").foregroundStyle(TalosPalette.muted).padding(.top, 12)
            } else {
                ProgressView().accessibilityLabel("等待登录结果").padding(.top, 12)
            }
        case .failure(let error):
            let copy = message(error)
            StartupHero(symbol: failureSymbol(error), title: copy.0, detail: copy.1)
            Text(serviceName).accessibilityLabel("连接服务").accessibilityValue(Text(verbatim: serviceName)).font(.footnote).foregroundStyle(TalosPalette.muted).padding(.top, 26)
        default:
            StartupHero(symbol: "cloud", badge: "network", title: "正在连接服务", detail: "\(serviceName)")
            ConnectionTrack().padding(.top, 24)
        }
    }

    @ViewBuilder private var actions: some View {
        switch account.phase {
        case .signedOut:
            Button("使用 Talos Cloud 登录") {
                registering = false
                account.signIn(open: open)
            }
            .buttonStyle(PrimaryAction()).accessibilityIdentifier("login.start")
            // Both paths use the Cloud-hosted authorization flow.
            Button("没有账号？创建账号") {
                registering = true
                account.signIn(open: open)
            }
            .accessibilityHint("在浏览器中注册")
            HStack(spacing: 7) {
                Image(systemName: "cloud").accessibilityHidden(true)
                Text(serviceName).accessibilityLabel("连接服务").accessibilityValue(Text(verbatim: serviceName))
            }
            .font(.footnote).foregroundStyle(TalosPalette.muted).frame(minHeight: 19).padding(.top, 16)
        case .waiting:
            Button("重新打开登录页") { Task { await account.reopen(open: open) } }
                .buttonStyle(PrimaryAction())
        case .failure(let error):
            let retryTitle: LocalizedStringKey = [.denied, .expired, .invalidSession].contains(error) ? "重新登录" : "重试"
            Button(retryTitle) {
                account.retry(open: open)
            }.buttonStyle(PrimaryAction())
            if error != .cleanup {
                if account.credential != nil {
                    Button("退出登录", role: .destructive) { onLogout() }
                } else if ![.storage, .denied, .expired].contains(error) {
                    Button("返回登录") { account.cancelLogin() }
                }
            }
        default: EmptyView()
        }
    }

    private func failureSymbol(_ error: AccountCoordinator.Failure) -> String {
        switch error {
        case .expired: "clock"
        case .denied: "xmark.circle"
        case .service: "icloud.slash"
        default: "exclamationmark.circle"
        }
    }

    private func message(_ error: AccountCoordinator.Failure) -> (LocalizedStringKey, LocalizedStringKey) {
        switch error {
        case .denied: ("未获得授权", "请在浏览器中确认登录。")
        case .expired: ("登录已过期", "请重新打开登录页。")
        case .invalidSession: ("需要重新登录", "账号已变化或授权已失效。")
        case .service: ("暂时无法连接服务", "请检查网络连接，然后重试。")
        case .access: ("暂时无法访问", "请确认当前账号具有访问权限。")
        case .storage: ("无法访问钥匙串", "请解锁设备后重试。")
        case .cleanup: ("退出尚未完成", "请解锁设备，重试清除本机的登录信息和草稿。")
        }
    }
}

struct StartupScreen<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        GeometryReader { geometry in
            ScrollView {
                VStack(spacing: 0, content: content)
                    .multilineTextAlignment(.center)
                    .font(.subheadline)
                    .buttonStyle(StartupLink())
                    .foregroundStyle(TalosPalette.ink)
                    .padding(.horizontal, 26)
                    .padding(.top, 4)
                    .padding(.bottom, 8 + max(0, 31 - geometry.safeAreaInsets.bottom))
                    .frame(maxWidth: 520, minHeight: geometry.size.height)
                    .frame(maxWidth: .infinity)
            }
            .scrollIndicators(.hidden)
        }
        .background(TalosPalette.base.ignoresSafeArea())
    }
}

private struct StartupLink: ButtonStyle {
    @ScaledMetric(relativeTo: .footnote) private var linkSize: CGFloat = 14

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.system(size: linkSize))
            .foregroundStyle(configuration.role == .destructive ? Color.red : TalosPalette.dim)
            .frame(minHeight: 48).contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

private struct ConnectionTrack: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var moving = false

    var body: some View {
        Capsule()
            .fill(TalosPalette.light)
            .frame(width: 150, height: 3)
            .overlay {
                Capsule()
                    .fill(Color(red: 0.435, green: 0.808, blue: 0.729))
                    .frame(width: 60)
                    .offset(x: reduceMotion ? 0 : (moving ? 45 : -45))
                    .animation(reduceMotion ? nil : .easeInOut(duration: 1.1).repeatForever(), value: moving)
            }
            .onAppear { moving = true }
            .accessibilityHidden(true)
    }
}

struct StartupHero: View {
    @ScaledMetric(relativeTo: .title2) private var titleSize: CGFloat = 25
    let symbol: String
    var badge: String? = nil
    let title: LocalizedStringKey
    let detail: LocalizedStringKey

    var body: some View {
        Image(systemName: symbol)
            .symbolRenderingMode(.monochrome)
            .font(.system(size: 32, weight: .light))
            .foregroundStyle(badge == nil ? TalosPalette.gold : TalosPalette.ink)
            .frame(width: 73, height: 73)
            .background(TalosPalette.light, in: Circle())
            .frame(width: 102, height: 102)
            .background(TalosPalette.panel, in: Circle())
            .overlay(Circle().stroke(TalosPalette.line))
            .background(Circle().fill(TalosPalette.light.opacity(0.26)).padding(-10))
            .overlay(alignment: .bottomTrailing) {
                if let badge {
                    Image(systemName: badge).font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(Color(red: 0.05, green: 0.21, blue: 0.18))
                        .frame(width: 29, height: 29)
                        .background(Color(red: 0.58, green: 0.87, blue: 0.81), in: Circle())
                        .background(Circle().fill(TalosPalette.base).padding(-4))
                }
            }
            .accessibilityHidden(true)
        Text(title).font(.system(size: titleSize, weight: .semibold)).tracking(-0.6)
            .frame(minHeight: 36).padding(.top, 22).accessibilityAddTraits(.isHeader)
        Text(detail).foregroundStyle(TalosPalette.muted).lineSpacing(5)
            .frame(maxWidth: 288, minHeight: 25).padding(.top, 8)
    }
}
#endif
