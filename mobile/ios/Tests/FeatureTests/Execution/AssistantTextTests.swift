import Foundation
@testable import ExecutionFeature
import Testing

struct AssistantTextTests {
    @Test func smallScreenRowsKeepLabelsAndBreaks() {
        let source = "## Intro\n| ID | Steps |\n| --- | --- |\n| 1 | Start<br>End |\n| 2 | a\\|b |\nNext"
        let blocks = AssistantText.blocks(source)
        guard blocks.count == 3, case .markdown("## Intro") = blocks[0],
              case .table(let result) = blocks[1], case .markdown("Next") = blocks[2] else {
            Issue.record("Expected a compact table between two Markdown blocks")
            return
        }
        #expect(String(result.characters) == "ID  1\nSteps  Start\nEnd\n\nID  2\nSteps  a|b")
    }

    @Test func extraCellsAndStreamingFragmentsAreNeverLost() {
        for source in [
            "| Key | Value |\n| --- | --- |\n| id | 7 | extra |",
            "| A | B |\n| -- | -- |\n| 1 | par"
        ] {
            let visible = AssistantText.blocks(source).map { block in
                switch block {
                case .markdown(let value): value
                case .table(let value): String(value.characters)
                }
            }
            #expect(visible.joined(separator: "\n") == source)
        }
    }

    @Test func fencedTablesAreCodeAndOnlyWebLinksCanOpen() {
        let source = "```md\n| A | B |\n| -- | -- |\n| 1 | 2 |\n```"
        guard case .markdown(let text) = AssistantText.blocks(source).first else {
            Issue.record("Expected fenced source to reach MarkdownUI unchanged")
            return
        }
        #expect(text == source)
        #expect(AssistantText.isWebLink(URL(string: "https://talos.love")!))
        for value in ["example://test", "file:///tmp/doc", "talos-file://id", "relative.md", "javascript:alert(1)"] {
            #expect(!AssistantText.isWebLink(URL(string: value)!))
        }
    }
}
