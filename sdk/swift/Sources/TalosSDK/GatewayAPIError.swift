import Foundation
import TalosModels
import TalosWire

/// The Gateway's public error envelope. Descriptions deliberately omit the server message.
public struct GatewayAPIError: Error, Sendable, CustomStringConvertible {
    public let detail: Wire.ApiError
    public let httpStatus: Int?
    public var description: String { "Gateway error (\(detail.code.rawValue))" }

    public var serviceError: ServiceError {
        HTTPClient.statusError(httpStatus ?? 200, code: detail.code.rawValue)
    }

    static func decode(_ value: GatewayValue?, status: Int? = nil) -> GatewayAPIError? {
        guard value?["localization"] != nil, let detail = try? value?.decode(Wire.ApiError.self) else { return nil }
        return .init(detail: detail, httpStatus: status)
    }
}
