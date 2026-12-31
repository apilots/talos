import TalosModels

package struct ExecutionGroup: Identifiable, Equatable {
    package let steps: [ExecutionStep]
    package var id: String { steps[0].id }

    // Match Web toolActivity and TimelineActivityGroup. Preserve first occurrence,
    // collecting unclassified calls in a single trailing category.
    package enum Activity: Equatable {
        case commands, read, edit, search, web, lookup, other

        init(tool: String) {
            switch tool.lowercased() {
            case "bash", "shell", "exec", "command": self = .commands
            case "read": self = .read
            case "edit", "write": self = .edit
            case "grep", "glob", "search": self = .search
            case "webfetch", "websearch", "web_fetch", "web_search": self = .web
            case "toolsearch", "tool_search": self = .lookup
            default: self = .other
            }
        }
    }

    package var activities: [Activity] {
        var labels = [Activity]()
        var other = false
        for step in steps {
            let activity = Activity(tool: step.tool)
            if activity == .other { other = true }
            else if !labels.contains(activity) { labels.append(activity) }
        }
        if other && !labels.isEmpty { labels.append(.other) }
        return labels
    }

    private init(_ steps: ArraySlice<ExecutionStep>) {
        self.steps = Array(steps)
    }

    package static func rows(_ steps: [ExecutionStep], inspected: Set<String> = []) -> [ExecutionGroup] {
        var rows: [ExecutionGroup] = []
        var start = steps.startIndex
        for (index, step) in steps.enumerated() {
            if step.state == .completed && !inspected.contains(step.id) { continue }
            if start < index {
                rows.append(ExecutionGroup(steps[start..<index]))
            }
            rows.append(ExecutionGroup(steps[index...index]))
            start = index + 1
        }
        if start < steps.endIndex {
            rows.append(ExecutionGroup(steps[start...]))
        }
        return rows
    }
}
