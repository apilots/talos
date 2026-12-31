import Foundation
import TalosModels

/// Scope describes the method's node parameter. The authenticated client owns Relay routing.
struct GatewayRoute: Sendable {
    enum Mode: Sendable { case none, query, queryRest, json, jsonRest, rpcDispatch }
    enum Scope: Sendable { case none, computer, root }
    let verb: String
    let path: String
    let mode: Mode
    let scope: Scope

    init(_ verb: String, _ path: String, _ mode: Mode, _ scope: Scope) {
        self.verb = verb
        self.path = path
        self.mode = mode
        self.scope = scope
    }
}
