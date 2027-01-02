import Foundation
import TalosModels
import Testing
@testable import SessionsFeature

struct ComposerSuggestionTests {
    private func trigger(_ text: String, cursor: Int? = nil, length: Int = 0, composing: Bool = false) -> ComposerTrigger? {
        ComposerTrigger.active(in: text, selection: NSRange(location: cursor ?? text.utf16.count, length: length),
                               composing: composing)
    }

    @Test func recognizesWebBoundariesOnlyAtEndOfQuery() {
        for prefix in ["", "please ", "请检查： ", "a\n", "🥑\t"] {
            #expect(trigger(prefix + "/")?.query == "")
            #expect(trigger(prefix + "/web")?.slash == true)
            #expect(trigger(prefix + "$A-z_0.")?.query == "A-z_0.")
        }
        for char in "([{\"'，。！？：；" {
            #expect(trigger("请检查\(char)$web")?.slash == false)
            #expect(trigger("请检查\(char)/web") == nil)
        }
        for value in ["https://example.com", "src/components/editor.tsx", "1/2", "please/web", "a$b", "$中文"] {
            #expect(trigger(value) == nil)
        }
        #expect(trigger("$web", cursor: 3) == nil)
        #expect(trigger("$web", cursor: 5) == nil)
        #expect(trigger("$web ", cursor: 4, length: 1) == nil)
        #expect(trigger("/web", composing: true) == nil)
        #expect(trigger("$web", composing: true) == nil)
    }

    @Test func editsPreserveSurroundingDraftAndUTF16Cursor() throws {
        let prefix = "👩‍💻 试试 "
        for suffix in ["", " now", "。"] {
            let value = prefix + "/bro" + suffix
            let active = try #require(trigger(value, cursor: prefix.utf16.count + 4))
            let edit = try #require(active.replacing(in: value, skill: "browser"))
            let inserted = prefix + "$browser" + (suffix.isEmpty ? " " : "")
            #expect(edit.text == inserted + suffix)
            #expect(edit.cursor == inserted.utf16.count)
            let command = try #require(active.replacing(in: value, skill: nil))
            #expect(command.text == prefix + suffix)
            #expect(command.cursor == prefix.utf16.count)
        }
    }

    @MainActor @Test func sideRequiresLeadingCommandAndWhitespaceBoundary() {
        let commands = ComposerCommand.available(hasSessionCommands: false, hasModels: false, goal: false, loop: false, side: true)
        #expect(trigger("/si")?.suggestions(commands: commands, skills: []) == [.command(.side)])
        #expect(trigger("note /si")?.suggestions(commands: commands, skills: []) == [])
        #expect(ConversationStore.sideQuestion("/Side") == "")
        #expect(ConversationStore.sideQuestion("/SIDE\n  question ") == "question")
        for text in [" /side", "note /side", "/sides", "/side.more", "/other"] {
            #expect(ConversationStore.sideQuestion(text) == nil)
        }
    }

    @Test func commandAvailabilityFilteringAndSkillCollisions() throws {
        let commands = ComposerCommand.available(hasSessionCommands: true, hasModels: false, goal: true, loop: false)
        #expect(commands == [.compact, .clear, .status, .goal])
        #expect(ComposerCommand.available(hasSessionCommands: false, hasModels: true, goal: false, loop: true)
                == [.model, .loop])
        let goal = ComposerSkill(name: "goal", displayName: nil, summary: "", scope: "system")
        let loop = ComposerSkill(name: "loop", displayName: nil, summary: "", scope: "system")
        let plugin = ComposerSkill(name: "goal", displayName: "Custom goal", summary: "", scope: "plugin")
        let slash = try #require(trigger("/GO"))
        #expect(slash.suggestions(commands: commands, skills: [goal, plugin]) == [.command(.goal), .skill(plugin)])
        let skill = try #require(trigger("$"))
        #expect(skill.suggestions(commands: commands, skills: [goal, loop, plugin]) == [.skill(loop), .skill(plugin)])
    }

    @Test func pluginMentionReplacesSelectionAndSeparatesAdjacentText() throws {
        let text = "打开文件"
        let edit = try #require(ComposerEdit.insertPlugin("read", in: text, selection: NSRange(location: 2, length: 0)))
        #expect(edit.text == "打开 $read 文件")
        #expect(edit.cursor == "打开 $read ".utf16.count)
        let replace = ComposerEdit.insertPlugin("read", in: "use old now", selection: NSRange(location: 4, length: 3))
        #expect(replace?.text == "use $read now")
    }
}
