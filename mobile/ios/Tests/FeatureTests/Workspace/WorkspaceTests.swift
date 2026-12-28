import Foundation
import TalosModels
import Testing
@testable import WorkspaceFeature

@MainActor
struct WorkspaceTests {
    @Test func dayReaderStripsStorageMetadataWithoutDroppingAuthoredNotes() {
        let text = """
        ---
        date: 2026-12-27
        ---
        # Dream Memory 2026-12-27
        ## Memories
        <!-- talos:dream-memory:example -->
        ### Review
        - **Kind:** preference
        - **Importance:** normal
        Keep this text.
        """
        #expect(DayMemoryText.lines(text) == ["### Review", "Keep this text."])
    }

    @Test func memoryPagesDeduplicateAndRejectCursorCycles() throws {
        let entry = WorkspaceMemory(nodeID: "mac", userID: "user", id: "id", title: "Title", text: "Body",
                                    kind: .preference, importance: .normal, sourceDate: "2026-05-01", occurredAt: 100)
        var results = MemoryResults(filter: MemoryFilter())
        try results.append(.init(entries: [entry], nextCursor: "one"))
        try results.append(.init(entries: [entry], nextCursor: "two"))
        #expect(results.entries == [entry])
        #expect(throws: ServiceError.invalidResponse) {
            try results.append(.init(entries: [], nextCursor: "one"))
        }
    }

    @Test func dateFilterUsesInclusiveBoundsAcrossDaylightSaving() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(identifier: "America/Los_Angeles"))
        let date = try #require(calendar.date(from: DateComponents(year: 2026, month: 3, day: 8)))
        let filter = MemoryFilter(query: "", kind: nil, date: date, calendar: calendar)
        let start = try #require(filter.sinceAt)
        let end = try #require(filter.untilAt)
        #expect(end - start + 1 == 23 * 3600)
    }

    @Test func deniedRefreshRemovesPreviousContentAndRetryClearsFailure() async {
        let state = WorkspaceLoad<String>()
        await state.load { "previous" }
        await state.load(keepingValue: true) { throw ServiceError.forbidden }
        #expect(state.value == nil && state.failure == .forbidden)
        await state.load { "reloaded" }
        #expect(state.value == "reloaded" && state.failure == nil)
    }
}
