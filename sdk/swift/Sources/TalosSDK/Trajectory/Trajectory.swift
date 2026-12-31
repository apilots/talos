import Foundation
import TalosModels
import TalosWire

extension GatewayAPI {
    /// Older hosts lack this operation. Authentication and transport failures still propagate.
    public func supportsTrajectory() async throws -> Bool {
        do {
            return try await trajectoryCapabilities().supported
        } catch let error as GatewayAPIError where error.detail.code == .resourceNotFound {
            return false
        } catch JSONRPCError.protocolError(code: -32601), ServiceError.server(code: "resourceNotFound") {
            return false
        }
    }

    /// Assemble UTF-8 pages for a single immutable snapshot. Missing references need no request.
    public func trajectoryPayload(
        identity: Wire.AgentTurnRef, ref: Wire.PayloadRef?
    ) async throws -> Wire.TrajectoryPayload? {
        guard let ref else { return nil }
        let pageLimit = 256 * 1024
        let payloadLimit = 4 * 1024 * 1024
        var body = Data()
        var cursor: GatewayField<String> = .null
        var seen = Set<String>()
        while true {
            try Task.checkCancellation()
            let page: Wire.TrajectoryReadPayloadResponse
            do {
                page = try await trajectoryReadPayload(.init(
                    cursor: cursor, identity: identity, limitBytes: .value(UInt32(pageLimit)), payloadId: ref.payloadId
                ))
            } catch is DecodingError {
                throw ServiceError.invalidResponse
            }
            try Task.checkCancellation()
            let count = page.data.utf8.count
            guard page.payloadId == ref.payloadId, page.encoding == .utf8Json,
                  count <= pageLimit, count <= payloadLimit - body.count else {
                throw ServiceError.invalidResponse
            }
            body.append(contentsOf: page.data.utf8)
            switch page.nextCursor {
            case .null:
                guard let value = try? JSONDecoder().decode(Wire.TrajectoryPayload.self, from: body)
                else { throw ServiceError.invalidResponse }
                return value
            case .value(let next):
                guard count > 0, !next.isEmpty, seen.insert(next).inserted else {
                    throw ServiceError.invalidResponse
                }
                cursor = .value(next)
            case .absent:
                throw ServiceError.invalidResponse
            }
        }
    }
}
