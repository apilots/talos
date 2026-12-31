import Foundation
import TalosModels
import TalosWire

extension GatewayClient: DirectoryBrowsing, DayMemoryReading, MaintenanceServing {
    public func directory(at path: String?) async throws -> DirectoryListing {
        let request = Wire.FsDirectoryReadRequest(nodeId: .value(nodeID), path: path.map { .value($0) } ?? .absent)
        let folder = try await workspaceCall { try await api.fsDirectoryRead(request).directory }
        guard folder.readable, !folder.path.isEmpty else { throw ServiceError.forbidden }
        var seen = Set<String>()
        let children = folder.entries.filter {
            $0.readable && !$0.hidden && !$0.path.isEmpty && $0.path != folder.path && seen.insert($0.path).inserted
        }.map(\.path)
        return DirectoryListing(path: folder.path, parent: folder.parent.value, children: children)
    }

    public func dayMemory(for entry: WorkspaceMemory) async throws -> String {
        guard entry.nodeID == nodeID, entry.userID == userID else { throw ServiceError.forbidden }
        let file = try await workspaceCall {
            try await api.memoryFileRead(.init(date: entry.sourceDate, nodeId: .value(nodeID))).file
        }
        guard file.date == entry.sourceDate else { throw ServiceError.invalidResponse }
        return file.content
    }

    public func maintenance() async throws -> [MaintenanceJob] {
        let list = try await workspaceCall { try await api.builtinJobList(.init(computerId: nodeID)).data }
        let jobs = try list.map(maintenanceJob)
        guard Set(jobs.map(\.id)).count == jobs.count else { throw ServiceError.invalidResponse }
        return jobs
    }

    public func controlMaintenance(_ job: MaintenanceJob, action: MaintenanceJob.Action) async throws -> MaintenanceJob {
        guard job.id.computer == nodeID, job.actions.contains(action),
              let kind = Wire.BuiltinJobId(rawValue: job.id.kind),
              let operation = Wire.BuiltinJobAction(rawValue: action.rawValue) else { throw ServiceError.forbidden }
        let current = try await maintenance().first { $0.id == job.id }
        guard current?.actions.contains(action) == true, current?.paused == job.paused,
              current?.running == job.running, current?.last == job.last else { throw ServiceError.invalidRequest }
        let response = try await workspaceCall {
            try await api.builtinJobControl(.init(action: operation, computerId: nodeID,
                executionInstanceId: job.id.instance, jobId: kind))
        }
        let result = try maintenanceJob(response)
        guard result.id == job.id else { throw ServiceError.invalidResponse }
        return result
    }

    private func maintenanceJob(_ row: Wire.BuiltinJobInfo) throws -> MaintenanceJob {
        guard row.computerId == nodeID, !row.executionInstanceId.isEmpty else { throw ServiceError.forbidden }
        let success: Bool?
        switch row.lastOutcome.value {
        case .succeeded: success = true
        case .failed: success = false
        case nil: success = nil
        }
        return MaintenanceJob(id: .init(computer: nodeID, instance: row.executionInstanceId, kind: row.id.rawValue),
            name: row.name, schedule: row.schedule, zone: row.timezone, paused: row.paused, running: row.running,
            next: row.nextDueAt.value.map { Date(timeIntervalSince1970: TimeInterval($0)) },
            last: row.lastFinishedAt.value.map { Date(timeIntervalSince1970: TimeInterval($0)) },
            succeeded: success, actions: row.availableActions.compactMap { .init(rawValue: $0.rawValue) })
    }
}
