#if targetEnvironment(simulator)
import SwiftUI
import TalosModels
import XCTest
@testable import ExecutionFeature
@testable import SessionsFeature

extension LiveConnectionsTests {
    func probeFiles(scope: SessionScope, project: SessionProject, file: SessionAttachment, run: String) async throws {
        let files = FilesStore(scope: scope, projectID: project.id)
        await files.reload()
        XCTAssertNil(files.failure)
        XCTAssertEqual(files.matching("review.md").first?.id, file.id)
        XCTAssertNotNil(files.dates[file.id])
        let service = try XCTUnwrap(scope.service as? any AttachmentPreviewServing)
        let content = try await service.preview(file, projectID: project.id)
        guard case .text(let text) = content, text.hasPrefix("# Review") else {
            XCTFail("Missing uploaded Markdown content")
            return
        }
        try await render("files-browser", run: run) {
            NavigationStack { FilesBrowser(scope: scope, project: project) }
        }
        try await render("files-preview", run: run) {
            FilePreviewSheet(scope: scope, projectID: project.id, target: FilePreviewTarget(id: file.id)) { _ in }
        }
        print("PASS scoped file search, preview prepare, read and close")
    }
}
#endif
