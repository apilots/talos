import TalosModels
import Observation

@MainActor @Observable
final class SubagentStore {
    let service: any SubagentServing
    private let sessionID: String
    private(set) var children: [SessionChild] = []
    private(set) var failed = false
    private(set) var loaded = false
    private var generation = 0
    var active: Int { children.filter(\.status.active).count }

    init(service: any SubagentServing, sessionID: String) {
        self.service = service
        self.sessionID = sessionID
    }

    func observe(parentRunning: Bool) async {
        repeat {
            await reload()
            guard parentRunning || active > 0 || failed else { return }
            do { try await Task.sleep(for: .seconds(failed ? 20 : 5)) } catch { return }
        } while !Task.isCancelled
    }

    func reload() async {
        generation += 1
        let revision = generation
        do {
            let rows = try await service.subagents(sessionID: sessionID)
            guard !Task.isCancelled, generation == revision else { return }
            loaded = true
            children = rows
            failed = false
        } catch {
            guard !Task.isCancelled, generation == revision else { return }
            failed = true
        }
    }
}

struct SubagentGroup: Identifiable {
    let id: SessionChild.Status
    let children: [SessionChild]

    static func ordered(_ children: [SessionChild]) -> [Self] {
        let groups = Dictionary(grouping: children, by: \.status)
        let order: [SessionChild.Status] = [.running, .waitingUserAction, .cancelling, .completed, .failed, .interrupted]
        return order.compactMap { status in
            groups[status].map { Self(id: status, children: $0) }
        }
    }
}
