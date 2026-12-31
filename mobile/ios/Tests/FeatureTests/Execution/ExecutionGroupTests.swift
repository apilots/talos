import ExecutionFeature
import TalosModels
import Testing

struct ExecutionGroupTests {
    private let completed = ["a", "b", "c", "d", "e"].map {
        ExecutionStep(id: $0, tool: "Read", state: .completed)
    }

    @Test func completedRunKeepsFirstIdentityAsItGrows() {
        #expect(ExecutionGroup.rows([]).isEmpty)
        let single = ExecutionGroup.rows([completed[0]])
        let group = ExecutionGroup.rows(completed)
        #expect(single.map(\.id) == ["a"])
        #expect(group.map(\.id) == single.map(\.id))
        #expect(group.map(\.steps) == [completed])
    }

    @Test func titlesUseFirstSeenActivitiesAndAppendOtherOnlyForMixedGroups() {
        func activities(_ names: [String]) -> [ExecutionGroup.Activity] {
            let steps = names.enumerated().map { ExecutionStep(id: String($0.offset), tool: $0.element, state: .completed) }
            return ExecutionGroup.rows(steps).first?.activities ?? []
        }
        #expect(activities(["Read", "Read", "Read"]) == [.read])
        #expect(activities(["external", "external2"]) == [])
        #expect(activities(["external", "Grep", "Glob", "Read", "Edit", "Write", "Bash",
                            "WebFetch", "WebSearch", "ToolSearch", "external2", "Read"])
                == [.search, .read, .edit, .commands, .web, .lookup, .other])
    }

    @Test func failureAndWaitingNeverDisappearIntoLookupGroup() {
        let steps = [ExecutionStep(id: "a", tool: "ToolSearch", state: .completed),
                     ExecutionStep(id: "b", tool: "mcp__talos_browser__browser_state", state: .failed),
                     ExecutionStep(id: "c", tool: "Bash", state: .waiting)]
        #expect(ExecutionGroup.rows(steps).map(\.steps) == steps.map { [$0] })
    }

    @Test func fileLabelsOnlyUseFileToolBasenames() {
        func label(_ tool: String, _ input: String?) -> String? {
            ExecutionStep(id: "step", tool: tool, state: .completed, input: input).fileLabel
        }
        #expect(label("Read", "/workspace/guide/login.md") == "login.md")
        #expect(label("Edit", "files.md") == "files.md")
        #expect(label("Write", nil) == nil)
        #expect(label("Bash", "cat /workspace/foo") == nil)
        #expect(label("Read", "multiple\nlines") == nil)
    }

    @Test func inspectedStepSeparatesCompletedRuns() {
        let rows = ExecutionGroup.rows(completed, inspected: ["c"])
        #expect(rows.map(\.id) == ["a", "c", "d"])
        #expect(rows.map(\.steps) == [Array(completed.prefix(2)), [completed[2]], Array(completed.suffix(2))])
    }

    @Test func otherStatesStayVisibleInOrder() {
        let states: [ExecutionStep.State] = [.queued, .running, .waiting, .failed, .cancelled, .unknown]
        let separate = states.enumerated().map { ExecutionStep(id: String($0.offset), tool: "Bash", state: $0.element) }
        let rows = ExecutionGroup.rows([completed[0]] + separate + completed.dropFirst())
        #expect(rows.map(\.steps) == [[completed[0]]] + separate.map { [$0] } + [Array(completed.dropFirst())])
    }

    @Test func summariesRequirePublicContent() {
        func displayed(_ text: String?, reasoning: Bool) -> String? {
            TurnExecution(turnID: "turn", state: .completed, steps: [], summary: text,
                          hasReasoning: reasoning).displaySummary
        }
        #expect(displayed(nil, reasoning: true) == nil)
        #expect(displayed(" \n ", reasoning: true) == nil)
        #expect(displayed("**Done**", reasoning: false) == "**Done**")
        #expect(displayed("Checked files", reasoning: true) == "Checked files")
    }

    @Test func filePreviewPreservesBlankLinesIndentationAndSourceOffsets() {
        func preview(_ offset: Int?) -> (path: String, numbered: String)? {
            ExecutionStep(id: "step", tool: "Read", state: .completed,
                          output: "src/file.swift\n  first\n\nthird\n…", fileOffset: offset).filePreview
        }
        #expect(preview(8)?.path == "src/file.swift")
        #expect(preview(8)?.numbered == " 9    first\n10  \n11  third\n…")
        #expect(preview(nil) == nil)
        #expect(preview(Int.max) == nil)
    }

    @Test func changesRespectTheDiffPrefix() {
        #expect(DiffLine("+ new") == .added)
        #expect(DiffLine("- old") == .removed)
        #expect(DiffLine("  + context") == .context)
        #expect(DiffLine("++counter") == .context)
    }

    @Test func compactTargetsUseOnlyFileNamesAndSearchOrWebArguments() {
        func target(_ tool: String, _ input: String) -> String? {
            ExecutionStep(id: "step", tool: tool, state: .completed, input: input).targetLabel
        }
        #expect(target("Grep", "pattern") == "pattern")
        #expect(target("ToolSearch", "lookup") == "lookup")
        #expect(target("WebFetch", "https://example.org") == "https://example.org")
        #expect(target("Write", "src\\project\\test.swift") == "test.swift")
        #expect(target("shell", "echo hello") == nil)
    }
}
