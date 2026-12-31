import Foundation

/// Read-only owner projections. Member execution roots are private to the Computer.
public protocol SwarmReading: Sendable {
    func swarms(sessionID: String) async throws -> [SessionSwarm]
    func swarmBoard(sessionID: String, taskID: String, before: UInt64?) async throws -> SwarmBoard
}

public protocol SwarmControlling: SwarmReading {
    /// Reuse the request ID only for a retry of this exact action and revision.
    func decideSwarm(sessionID: String, task: SessionSwarm, action: SessionSwarm.Action,
                     requestID: UUID) async throws -> SessionSwarm
}

public struct SessionSwarm: Decodable, Sendable, Identifiable, Equatable {
    public enum Action: Sendable, Equatable {
        case confirm, cancel, edit(Plan)
    }

    public enum Status: String, Decodable, Sendable {
        case pendingConfirmation, active, cancelling, cancelled, completed, failed

        public var isLive: Bool {
            self == .pendingConfirmation || self == .active || self == .cancelling
        }
    }

    public struct Revision: Decodable, Sendable, Equatable {
        public let objectiveRevision: UInt64
        public let planRevision: UInt64
    }

    public struct Plan: Decodable, Sendable, Equatable {
        public var members: [Member]
        public var successCriteria: [String]
        public let costWarning: String

        public var hasValidText: Bool {
            func valid(_ text: String) -> Bool {
                text.utf8.count <= 4096 && !text.contains("\0") &&
                    !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            }
            return !members.isEmpty && members.allSatisfy { valid($0.responsibility) }
                && !successCriteria.isEmpty && successCriteria.allSatisfy(valid)
        }
    }

    public struct Member: Decodable, Sendable, Equatable, Identifiable {
        public enum Role: String, Decodable, Sendable { case worker, verifier, integrator }
        public var id: String { memberId }
        public let memberId: String
        public let name: String
        public var responsibility: String
        public let dependsOn: [String]
        public let role: Role
    }

    public struct Progress: Decodable, Sendable, Equatable {
        public enum State: String, Decodable, Sendable { case pending, running, completed, failed }
        public let memberId: String
        public let state: State
    }

    public var id: String { taskId }
    public let taskId: String
    public let revision: Revision
    public let objective: String
    public let status: Status
    public let plan: Plan
    public let progress: [Progress]
    public let latestSeq: UInt64
}

public struct SwarmBoard: Decodable, Sendable, Equatable {
    public struct Post: Decodable, Sendable, Equatable, Identifiable {
        public var id: UInt64 { seq }
        public let seq: UInt64
        public let sender: String
        public let body: String
    }

    public let posts: [Post]
    public let latestSeq: UInt64
    public let hasMore: Bool
}
