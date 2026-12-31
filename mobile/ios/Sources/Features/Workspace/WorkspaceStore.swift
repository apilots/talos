import Foundation
import Observation
import TalosModels

@Observable @MainActor
final class WorkspaceLoad<Value: Sendable> {
    private var generation = 0
    private(set) var value: Value?
    private(set) var loading = false
    private(set) var failure: ServiceError?

    func load(keepingValue: Bool = false, _ operation: () async throws -> Value) async {
        generation += 1
        let revision = generation
        loading = true
        failure = nil
        if !keepingValue { value = nil }
        defer { if revision == generation { loading = false } }
        do {
            let result = try await operation()
            guard revision == generation, !Task.isCancelled else { return }
            value = result
        } catch {
            guard revision == generation, !Task.isCancelled else { return }
            failure = error as? ServiceError ?? .network
            if failure == .forbidden || failure == .unauthorized { value = nil }
        }
    }
}

struct MemoryResults: Sendable {
    let filter: MemoryFilter
    private(set) var entries = [WorkspaceMemory]()
    private(set) var nextCursor: String?
    private var seenIDs = Set<String>()
    private var cursors = Set<String>()

    init(filter: MemoryFilter) { self.filter = filter }

    mutating func append(_ page: MemoryPage) throws {
        if let next = page.nextCursor, !cursors.insert(next).inserted { throw ServiceError.invalidResponse }
        entries += page.entries.filter { seenIDs.insert($0.id).inserted }
        nextCursor = page.nextCursor
    }
}

extension MemoryFilter {
    init(query: String, kind: WorkspaceMemory.Kind?, date: Date?, calendar: Calendar) {
        let interval = date.flatMap { calendar.dateInterval(of: .day, for: $0) }
        self.init(query: query, kind: kind,
                  sinceAt: interval.map { Int64($0.start.timeIntervalSince1970) },
                  untilAt: interval.map { Int64($0.end.timeIntervalSince1970) - 1 })
    }
}

/// Mobile displays the authored text, keeping the Dream Memory storage envelope out of the reader.
enum DayMemoryText {
    static func lines(_ text: String) -> [String] {
        var lines = text.components(separatedBy: .newlines)
        if lines.first == "---", let end = lines.dropFirst().firstIndex(of: "---") {
            lines.removeFirst(end + 1)
        }
        let metadata = ["Occurred At", "Kind", "Importance", "Durability", "Archived"]
        return lines.filter { line in
            !line.trimmingCharacters(in: .whitespaces).isEmpty &&
            !line.hasPrefix("<!-- talos:dream-memory:") && !line.hasPrefix("# Dream Memory ") &&
            line != "## Memories" && !metadata.contains { line.hasPrefix("- **" + $0 + ":**") }
        }
    }
}
