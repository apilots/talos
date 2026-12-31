import Foundation

public struct DirectoryListing: Sendable, Equatable {
    public let path: String
    public let parent: String?
    public let children: [String]
    public init(path: String, parent: String?, children: [String]) {
        self.path = path
        self.parent = parent
        self.children = children
    }
}

public protocol DirectoryBrowsing: Sendable {
    func directory(at path: String?) async throws -> DirectoryListing
}

public protocol DayMemoryReading: Sendable {
    func dayMemory(for entry: WorkspaceMemory) async throws -> String
}

public struct MaintenanceJob: Identifiable, Equatable, Sendable {
    public enum Action: String, Sendable { case pause, resume, runOnce }
    public struct ID: Hashable, Sendable {
        public let computer: String
        public let instance: String
        public let kind: String

        public init(computer: String, instance: String, kind: String) {
            self.computer = computer
            self.instance = instance
            self.kind = kind
        }
    }
    public let id: ID
    public let name: String
    public let schedule: String
    public let zone: String
    public let paused: Bool
    public let running: Bool
    public let next: Date?
    public let last: Date?
    public let succeeded: Bool?
    public let actions: [Action]

    public init(id: ID, name: String, schedule: String, zone: String, paused: Bool, running: Bool,
                next: Date?, last: Date?, succeeded: Bool?, actions: [Action]) {
        self.id = id
        self.name = name
        self.schedule = schedule
        self.zone = zone
        self.paused = paused
        self.running = running
        self.next = next
        self.last = last
        self.succeeded = succeeded
        self.actions = actions.filter {
            switch $0 {
            case .pause: return !paused
            case .resume: return paused
            case .runOnce: return !running
            }
        }
    }
}

public protocol MaintenanceServing: Sendable {
    func maintenance() async throws -> [MaintenanceJob]
    func controlMaintenance(_ job: MaintenanceJob, action: MaintenanceJob.Action) async throws -> MaintenanceJob
}
