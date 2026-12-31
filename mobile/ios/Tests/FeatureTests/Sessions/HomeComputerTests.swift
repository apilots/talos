import TalosModels
import Testing
@testable import SessionsFeature

struct HomeComputerTests {
    let first = Computer(id: "a", name: "Mac Studio", available: true)
    let second = Computer(id: "b", name: "Mac Studio", available: true)
    let offline = Computer(id: "c", name: "上海电脑", available: false)

    @Test func searchSeparatesAvailabilityAndPreservesIDs() {
        let choices = ComputerChoices(entries: [first, offline, second])
        #expect(choices.label(for: first) != choices.label(for: second))
        #expect(choices.matches(" mac ", available: true) == [first, second])
        #expect(choices.matches("上海", available: true).isEmpty)
        #expect(choices.matches(" 电脑", available: false) == [offline])
        #expect(choices.matches("", available: true) == [first, second])
    }

    @Test func writesRequireOneFreshOnlineSelection() {
        let choices = ComputerChoices(entries: [first, offline, second])
        for id in [nil, "c", "removed"] {
            #expect(choices.destination(id: id, refreshing: false, failed: false) == nil)
        }
        #expect(choices.destination(id: "b", refreshing: true, failed: false) == nil)
        #expect(choices.destination(id: "b", refreshing: false, failed: true) == nil)
        #expect(choices.destination(id: "b", refreshing: false, failed: false) == second)
    }

    @Test func gridKeepsSettingsSeparateFromSixTools() {
        #expect(WorkspaceAction.tools == [.projects, .files, .plugins, .memory, .automation, .computers])
        #expect(!WorkspaceAction.tools.contains(.settings))
    }
}
