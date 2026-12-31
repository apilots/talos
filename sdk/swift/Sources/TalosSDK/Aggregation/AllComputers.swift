import Foundation
import TalosModels
import TalosWire

public struct ComputerResource<Item: Sendable>: Sendable {
    public let computer: Computer
    public let item: Item
}

public struct UnavailableComputer: Sendable {
    public enum Reason: Sendable { case offline, unreachable }
    public let computer: Computer
    public let reason: Reason
    public let error: ServiceError?
}

public struct AllComputersPage<Item: Sendable>: Sendable {
    public let items: [ComputerResource<Item>]
    public let nextCursor: String?
    public let unavailableComputers: [UnavailableComputer]
}

/// Compatible with the TypeScript SDK's base64url JSON boundary.
/// IDs follow JavaScript UTF-16 order, including non-ASCII resource names.
private struct Boundary: Codable, Comparable {
    let timestamp: Double
    let computerId: String
    let resourceId: String

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.timestamp == rhs.timestamp && lhs.computerId.utf16.elementsEqual(rhs.computerId.utf16)
            && lhs.resourceId.utf16.elementsEqual(rhs.resourceId.utf16)
    }

    static func < (lhs: Self, rhs: Self) -> Bool {
        if lhs.timestamp != rhs.timestamp { return lhs.timestamp > rhs.timestamp }
        if !lhs.computerId.utf16.elementsEqual(rhs.computerId.utf16) {
            return lhs.computerId.utf16.lexicographicallyPrecedes(rhs.computerId.utf16)
        }
        return lhs.resourceId.utf16.lexicographicallyPrecedes(rhs.resourceId.utf16)
    }

    static func decode(_ cursor: String) throws -> Self {
        guard cursor.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "-_=".contains($0)) }) else {
            throw ServiceError.invalidRequest
        }
        let base = cursor.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        let padded = base + String(repeating: "=", count: (4 - base.count % 4) % 4)
        guard let data = Data(base64Encoded: padded), let key = try? JSONDecoder().decode(Self.self, from: data),
              !key.computerId.isEmpty, !key.resourceId.isEmpty else { throw ServiceError.invalidRequest }
        return key
    }

    func encode() throws -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        // Preserve the exact JSON field order produced by encodeAllComputersCursor.
        var payload = Data(#"{"timestamp":"#.utf8)
        payload += try encoder.encode(timestamp)
        payload += Data(#","computerId":"#.utf8)
        payload += try encoder.encode(computerId)
        payload += Data(#","resourceId":"#.utf8)
        payload += try encoder.encode(resourceId)
        payload.append(125)
        return payload.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}

private protocol Resource: Sendable {
    var owner: String { get }
    var resourceID: String { get }
    var timestamp: Double { get }
}

extension Wire.AgentSummary: Resource {
    fileprivate var owner: String { agentRef.nodeId }
    fileprivate var resourceID: String { agentRef.agentId }
    fileprivate var timestamp: Double {
        if let activity = activity.value { return Double(activity.lastActivityAt) }
        guard let metadata = metadata.value else { return 0 }
        return Double(metadata.updatedAt == 0 ? metadata.createdAt : metadata.updatedAt)
    }
}

extension Wire.ProjectInfo: Resource {
    fileprivate var owner: String { nodeId }
    fileprivate var resourceID: String { project_id }
    fileprivate var timestamp: Double { Double(updated_at == 0 ? created_at : updated_at) }
}

extension Wire.SessionListEntry: Resource {
    fileprivate var owner: String { nodeId }
    fileprivate var resourceID: String { id }
    fileprivate var timestamp: Double { Double(lastActivity == 0 ? createdAt : lastActivity) }
}

extension ConnectionClient {
    public func listAllComputersAgents(
        _ credential: Credential, query: String? = nil, limit: Int = 50,
        cursor: String? = nil, computers: [Computer]? = nil
    ) async throws -> AllComputersPage<Wire.AgentSummary> {
        try await aggregate(credential, computers, limit, cursor, scanAll: true) { api, id, after, count in
            let page = try await api.agentList(.init(
                cursor: after, limit: .value(UInt32(min(count ?? 100, 100))), nodeId: .value(id),
                query: query.flatMap { $0.isEmpty ? nil : .value($0) } ?? .absent))
            return (page.data, page.nextCursor.value)
        }
    }

    public func listAllComputersProjects(
        _ credential: Credential, limit: Int? = nil, cursor: String? = nil, computers: [Computer]? = nil
    ) async throws -> AllComputersPage<Wire.ProjectInfo> {
        try await aggregate(credential, computers, limit, cursor) { api, id, _, _ in
            (try await api.projectList(.init(nodeId: .value(id))).projects, nil)
        }
    }

    public func listAllComputersSessions(
        _ credential: Credential, pinned: Bool? = nil, withoutProject: Bool? = nil,
        providerKind: Wire.AgentProviderKind? = nil, boundAgentID: String? = nil, projectID: String? = nil,
        limit: Int? = nil, offset: Int = 0, cursor: String? = nil, computers: [Computer]? = nil
    ) async throws -> AllComputersPage<Wire.SessionListEntry> {
        try await aggregate(credential, computers, limit, cursor, offset: max(0, offset)) { api, id, after, count in
            let page = try await api.sessionList(.init(
                after: after, boundAgentId: boundAgentID.map(GatewayField.value) ?? .absent,
                limit: count.map { .value(UInt64($0)) } ?? .absent, nodeId: .value(id),
                pinned: pinned.map(GatewayField.value) ?? .absent, projectId: projectID.map(GatewayField.value) ?? .absent,
                providerKind: providerKind.map(GatewayField.value) ?? .absent,
                withoutProject: withoutProject.map(GatewayField.value) ?? .absent))
            guard page.sessions.allSatisfy({ $0.userId == credential.account.id }) else { throw ServiceError.forbidden }
            return (page.sessions, page.nextCursor.value)
        }
    }

    private func aggregate<Item: Resource>(
        _ credential: Credential, _ supplied: [Computer]?, _ limit: Int?, _ cursor: String?,
        offset: Int = 0, scanAll: Bool = false,
        fetch: @escaping @Sendable (GatewayAPI, String, GatewayField<String>, Int?) async throws -> ([Item], String?)
    ) async throws -> AllComputersPage<Item> {
        let boundary = try cursor.map(Boundary.decode)
        let directory: [Computer]
        if let supplied { directory = supplied } else { directory = try await computers(credential) }
        let size = limit.map { max(1, $0) } ?? Int.max
        // Each Computer contributes one extra candidate to detect a subsequent global page.
        let target = limit.map { _ in size >= Int.max - offset ? Int.max : size + offset + 1 }
        var unavailable = directory.filter { !$0.available }.map {
            UnavailableComputer(computer: $0, reason: .offline, error: nil)
        }
        typealias Entry = (Boundary, ComputerResource<Item>)
        var merged: [Entry] = []
        var failures: [Int: UnavailableComputer] = [:]
        try await withThrowingTaskGroup(of: (Int, Result<[Entry], ServiceError>).self) { group in
            for (index, computer) in directory.enumerated() where computer.available {
                group.addTask {
                    let api = gateway(for: computer, credential: credential).api
                    var entries: [Entry] = []
                    var seen = Set<String>()
                    var after: GatewayField<String> = .absent
                    do {
                        repeat {
                            try Task.checkCancellation()
                            // Agent pages are not guaranteed to be in activity order.
                            let count = scanAll ? target.flatMap { $0 > entries.count ? $0 - entries.count : nil } : target
                            let (items, next) = try await fetch(api, computer.id, after, count)
                            for item in items {
                                guard item.owner == computer.id, !item.resourceID.isEmpty else { throw ServiceError.invalidResponse }
                                let time = item.timestamp
                                let key = Boundary(timestamp: time > 0 && time < 1e12 ? time * 1000 : time,
                                                   computerId: computer.id, resourceId: item.resourceID)
                                if let boundary, !(boundary < key) { continue }
                                entries.append((key, ComputerResource(computer: computer, item: item)))
                            }
                            guard let next, !next.isEmpty, seen.insert(next).inserted else { break }
                            after = .value(next)
                        } while scanAll || entries.count < (target ?? Int.max)
                        return (index, .success(entries))
                    } catch is CancellationError { throw CancellationError() }
                    catch {
                        let failure = (error as? GatewayAPIError)?.serviceError ?? (error as? ServiceError) ?? .invalidResponse
                        if failure == .invalidRequest { throw error }
                        if case .server(let code) = failure,
                           ["invalidRequest", "invalidRetryRequest", "invalidCursor", "invalidName", "invalidPath"].contains(code) {
                            throw error
                        }
                        return (index, .failure(failure))
                    }
                }
            }
            for try await (index, result) in group {
                switch result {
                case .success(let entries): merged.append(contentsOf: entries)
                case .failure(let error):
                    failures[index] = UnavailableComputer(computer: directory[index], reason: .unreachable, error: error)
                }
            }
        }
        try Task.checkCancellation()
        unavailable += failures.keys.sorted().compactMap { failures[$0] }
        merged.sort { $0.0 < $1.0 }
        let remaining = merged.dropFirst(offset)
        let page = remaining.prefix(size)
        let next = remaining.count > size ? try page.last?.0.encode() : nil
        return AllComputersPage(items: page.map(\.1), nextCursor: next, unavailableComputers: unavailable)
    }
}

/// A display label only. Always use the Computer and Agent IDs for routing.
public struct QualifiedAgentName: Equatable, Sendable, CustomStringConvertible {
    public let agentName: String
    public let computerName: String?

    public init(agentName: String, computerName: String? = nil) {
        self.agentName = agentName.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = computerName?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.computerName = name == "" ? nil : name
    }

    public init(parsing label: String) {
        if let separator = label.lastIndex(of: "@") {
            self.init(agentName: String(label[..<separator]), computerName: String(label[label.index(after: separator)...]))
        } else {
            self.init(agentName: label)
        }
    }

    public var description: String {
        computerName.map { agentName + "@" + $0 } ?? agentName
    }
}
