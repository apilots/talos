import TalosModels
import Testing
@testable import ExecutionFeature

struct FileReferenceTests {
    @Test func transcriptOffersOnlyExplicitRegisteredFiles() {
        let links = "[A](talos-file://id_1) ![B](talos-file://id_1) [C](talos-file://id/other) [D](https://example.org)"
        let answer = SessionMessage(id: "1", role: .assistant, text: links)
        #expect(FilePreviewTarget.references(in: answer).map(\.id) == ["id_1"])
        let input = SessionMessage(id: "2", role: .user, parts: [.text(links), .fileReference("p-2"), .file])
        #expect(FilePreviewTarget.references(in: input).map(\.id) == ["p-2"])
        #expect(FilePreviewTarget.unique(["../local", "a\n", "a", "a", ""]).map(\.id) == ["a"])
    }
}
