import TalosModels

public protocol GatewayTransport: Sendable {
    func call(_ method: String, params: GatewayValue) async throws -> GatewayValue
}

public enum GatewayTransportError: Error, Equatable, Sendable {
    case unsupported(String)
}
