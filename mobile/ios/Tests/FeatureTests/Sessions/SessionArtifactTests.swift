import Foundation
import TalosModels
import Testing
@testable import SessionsFeature

struct SessionArtifactTests {
    private func item(_ id: String, _ seconds: Double, image: Bool = true, category: SessionFileCategory = .published) -> SessionFileItem {
        SessionFileItem(category: category, file: .init(id: id, userID: "u", computerID: "node", projectID: nil,
                                    filename: id, mimeType: image ? "image/png" : "text/plain", sizeBytes: 16),
                        date: Date(timeIntervalSince1970: seconds))
    }

    @Test func recentPhotosStayTogetherWithoutReorderingDocuments() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let rows = SessionFileGroup.timeline([
            item("early", 1), item("second", 500), item("second", 500), item("last", 510),
            item("doc", 490, image: false), item("other", 482)
        ], calendar: calendar)
        #expect(rows.map(\.id) == ["last", "doc", "other", "early"])
        #expect(rows.first?.photos.map(\.id) == ["last", "second"])
        #expect(rows[1].photos.isEmpty)
    }

    @Test func photosRespectMidnightAndStableServerOrder() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let rows = SessionFileGroup.timeline([item("a", 86401), item("b", 86401), item("c", 86399)], calendar: calendar)
        #expect(rows.map(\.id) == ["a", "c"])
        #expect(rows.first?.photos.map(\.id) == ["a", "b"])
    }

    @Test func allKeepsSourcesSeparateAndFiltersBeforeDeduplication() {
        let items = [item("shared", 60, category: .uploads), item("new", 96),
                     item("shared", 95), item("upload", 94, category: .uploads), item("older", 90)]
        let all = SessionFileGroup.timeline(items)
        #expect(all.map(\.id) == ["new", "upload", "older"])
        #expect(all.allSatisfy { $0.showsTime })
        #expect(all.first?.photos.map(\.id) == ["new", "shared"])
        let uploads = SessionFileGroup.timeline(items, filter: .uploads)
        #expect(uploads.first?.photos.map(\.id) == ["upload", "shared"])
        let published = SessionFileGroup.timeline(items, filter: .published)
        #expect(published.first?.photos.map(\.id) == ["new", "shared", "older"])
    }
}
