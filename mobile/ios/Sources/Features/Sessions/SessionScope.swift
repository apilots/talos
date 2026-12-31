import TalosModels
import SessionStorage

@MainActor
struct SessionScope {
    let service: any SessionServing
    let drafts: SessionDraftStore
    let computerName: String
    let onUnauthorized: () -> Void
    let onUnavailable: () -> Void
    var management: (any SessionManaging)? { service as? any SessionManaging }

    func scoped(projectID: String?) -> SessionScope {
        SessionScope(service: service, drafts: drafts.scoped(projectID: projectID), computerName: computerName,
                     onUnauthorized: onUnauthorized, onUnavailable: onUnavailable)
    }

    // A disconnected Computer can briefly return a relay 502–504. Live readers
    // should retry in place without navigating back to the directory.
    static func interruptedConnection(_ error: Error) -> Bool {
        switch error as? ServiceError {
        case .network, .unavailable: true
        default: false
        }
    }

    func explain(_ error: Error, fallback: String) -> String {
        guard drafts.isCurrent, !Task.isCancelled else { return fallback }
        switch error as? ServiceError {
        case .unauthorized:
            onUnauthorized()
            return "登录已失效，请重新登录。"
        case .unavailable:
            onUnavailable()
            return "暂时无法连接电脑。"
        case .forbidden:
            return "当前账号没有此操作的权限。"
        case .server(code: "providerAuthenticationRequired"):
            return "请先在电脑上登录此 Agent Provider，然后重新加载。"
        case .server(code: "unsupportedMediaType"):
            return "电脑不支持此文件格式。"
        case .server(code: "uploadTooLarge"):
            return "文件超过电脑的上传限制。"
        case .network:
            return "网络连接中断，请稍后重试。"
        default:
            return fallback
        }
    }
}
