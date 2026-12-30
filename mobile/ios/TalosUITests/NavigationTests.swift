import XCTest

/// Runs on a disposable Simulator populated by the opt-in public probe.
@MainActor
final class NavigationTests: XCTestCase {
    let app = XCUIApplication()

    func button(_ key: String) -> XCUIElement { app.buttons[key].firstMatch }

    @discardableResult
    func tap(_ key: String) throws -> XCUIElement {
        let item = button(key)
        guard (item.exists || item.waitForExistence(timeout: 6)), item.isHittable else {
            capture("failed-route")
            throw NSError(domain: "Navigation: " + key, code: 1)
        }
        item.tap()
        return item
    }

    func capture(_ name: String) {
        Thread.sleep(forTimeInterval: 0.6)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    private func connect() throws {
        app.launch()
        let computer = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Docker Touch")).firstMatch
        guard computer.waitForExistence(timeout: 25) else {
            capture("failed-directory")
            throw NSError(domain: "Navigation: Computer", code: 2)
        }
        computer.tap()
        XCTAssertTrue(button("sessions.home").waitForExistence(timeout: 15))
    }

    func start() throws {
        guard ProcessInfo.processInfo.environment["TALOS_UI_ACCEPTANCE"] == "1" else {
            throw XCTSkip("Public Simulator acceptance only")
        }
        continueAfterFailure = false
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-AppleLocale", "zh_CN"]
        try connect()
    }

    func testTimelineDetails() throws {
        try start()
        try tap("sessions.row")
        let process = button("execution.process")
        XCTAssertTrue(process.waitForExistence(timeout: 30))
        XCTAssertEqual(process.value as? String, "已折叠")
        capture("touch-timeline-group")
        process.tap()
        let completed = button("execution.completedTools")
        XCTAssertTrue(completed.waitForExistence(timeout: 6))
        let reasoning = button("execution.reasoning")
        if reasoning.exists {
            if !reasoning.isHittable { app.swipeDown() }
            XCTAssertEqual(reasoning.value as? String, "已折叠")
            reasoning.tap()
            XCTAssertEqual(reasoning.value as? String, "已展开")
            if !reasoning.isHittable { app.swipeDown() }
            capture("touch-timeline-reasoning")
            reasoning.tap()
        }
        let groups = app.buttons.matching(identifier: "execution.completedTools")
        let steps = app.buttons.matching(identifier: "execution.step")
        let count = groups.count
        var seen = Set<String>()
        func reveal(_ item: XCUIElement) {
            for _ in 0..<3 where !item.isHittable {
                if item.frame.midY < app.frame.midY { app.swipeDown() }
                else { app.swipeUp() }
            }
            XCTAssertTrue(item.isHittable)
        }
        for index in 0..<count {
            let group = groups.element(boundBy: index)
            reveal(group)
            group.tap()
            XCTAssertTrue(steps.firstMatch.waitForExistence(timeout: 6))
            if index == count - 1 { capture("touch-timeline-tools") }
            for (label, name) in [("查找工具", "lookup"), ("读取文件", "read"), ("修改文件", "edit"),
                                  ("搜索文件", "grep"), ("运行命令", "command")] {
                let step = steps.matching(NSPredicate(format: "label CONTAINS %@", label)).firstMatch
                guard step.exists else { continue }
                if name == "command" && index < count - 1 { continue }
                reveal(step)
                step.tap()
                XCTAssertEqual(step.value as? String, "已展开")
                if name != "lookup" {
                    let result = app.staticTexts["execution.output"].firstMatch
                    XCTAssertTrue(result.waitForExistence(timeout: 4))
                    reveal(result)
                } else {
                    XCTAssertTrue(app.staticTexts["工具指引"].firstMatch.waitForExistence(timeout: 4))
                    reveal(step)
                }
                let headerY = step.frame.minY + 22
                if headerY > app.frame.height * 0.45 {
                    let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.15, dy: 0.70))
                    let offset = min(app.frame.height * 0.43, headerY - app.frame.height * 0.32)
                    start.press(forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -offset)),
                                withVelocity: .slow, thenHoldForDuration: 0.3)
                }
                capture("touch-timeline-" + name)
                if name == "command" {
                    try tap("复制代码")
                    XCTAssertTrue(button("已复制").waitForExistence(timeout: 2))
                }
                reveal(step)
                // On iOS 27 XCTest may include the expanded detail in the row's frame.
                let point = CGVector(dx: step.frame.midX, dy: step.frame.minY + 22)
                app.coordinate(withNormalizedOffset: .zero).withOffset(point).tap()
                let closed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "已折叠"), object: step)
                if XCTWaiter.wait(for: [closed], timeout: 2) != .completed {
                    capture("touch-timeline-close-" + name)
                    XCTFail("Failed to close " + name)
                }
                seen.insert(name)
            }
            reveal(group)
            group.tap()
            XCTAssertTrue(steps.firstMatch.waitForNonExistence(timeout: 6))
        }
        XCTAssertTrue(seen.isSuperset(of: ["read", "edit", "grep", "command"]))
        try tap("返回")
        try tap("sessions.row")
        XCTAssertTrue(process.waitForExistence(timeout: 30))
        XCTAssertEqual(process.value as? String, "已折叠")
        XCTAssertFalse(steps.firstMatch.exists)
        if reasoning.exists { XCTAssertEqual(reasoning.value as? String, "已折叠") }
        capture("touch-timeline-reopen")
    }

    func testReplyActions() throws {
        guard ProcessInfo.processInfo.environment["TALOS_IOS_DISPOSABLE_ACTIONS"] == "1" else {
            throw XCTSkip("Only for the disposable Computer")
        }
        try start()
        let rows = app.buttons.matching(identifier: "sessions.row")
        let process = button("execution.process")
        let initial = rows.count
        if initial == 0 {
            try tap("sessions.compose")
            let field = app.descendants(matching: .any)["session.message"].firstMatch
            XCTAssertTrue(field.waitForExistence(timeout: 12))
            let prompt = "Run only this Bash command: sleep 6 && echo READY. Reply with a short Markdown summary of the result."
            let send = try typeForSend(prompt, in: field)
            send.tap()
            XCTAssertTrue(process.waitForExistence(timeout: 35))
            if app.keyboards.firstMatch.exists {
                let drag = app.coordinate(withNormalizedOffset: CGVector(dx: 0.75, dy: 0.25))
                drag.press(forDuration: 0.08, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.75, dy: 0.98)))
            }
            capture("touch-reply-live")
            XCTAssertEqual(process.value as? String, "已展开")
        } else {
            rows.firstMatch.tap()
        }
        let more = button("reply.more")
        guard more.waitForExistence(timeout: 80) else {
            capture("touch-reply-missing")
            throw NSError(domain: "Reply actions", code: 1)
        }
        XCTAssertEqual(process.value as? String, "已折叠")
        XCTAssertFalse(button("execution.step").exists)
        XCTAssertTrue(button("reply.copy").exists)
        for id in ["reply.helpful", "reply.unhelpful"] {
            XCTAssertTrue(button(id).exists)
            XCTAssertFalse(button(id).isEnabled)
        }
        XCTAssertTrue(app.staticTexts["reply.time"].firstMatch.exists)
        capture("touch-reply-footer")
        try tap("reply.copy")
        XCTAssertTrue(button("reply.copy").wait(for: \.label, toEqual: "已复制", timeout: 2))
        capture("touch-reply-copied")
        process.tap()
        XCTAssertTrue(button("execution.step").exists || button("execution.completedTools").exists)
        capture("touch-reply-expanded")
        process.tap()
        try tap("reply.more")
        let fork = button("reply.fork")
        capture("touch-reply-menu")
        if fork.exists { fork.tap() } else { try tap("分支为新会话") }
        XCTAssertTrue(fork.waitForNonExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 1)
        XCTAssertTrue(process.waitForExistence(timeout: 20))
        capture("touch-reply-branch")
        try tap("返回")
        XCTAssertTrue(button("reply.more").waitForExistence(timeout: 10))
        try tap("返回")
        XCTAssertTrue(rows.element(boundBy: max(initial, 1)).waitForExistence(timeout: 15))
        capture("touch-reply-sessions")
    }

    func testQueuePreview() throws {
        try start()
        try tap("sessions.row")
        let header = button("session.queue")
        XCTAssertTrue(header.waitForExistence(timeout: 25))
        let rows = app.buttons.matching(identifier: "session.queue.item")
        XCTAssertEqual(rows.count, 0)
        capture("touch-queue-three")
        header.tap()
        XCTAssertTrue(app.staticTexts["排队消息"].firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(rows.count, 3)
        capture("touch-queue-sheet")
        let second = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "列出需要核对")).firstMatch
        XCTAssertTrue(second.waitForExistence(timeout: 5))
        second.tap()
        XCTAssertTrue(button("撤回消息").waitForExistence(timeout: 6))
        capture("touch-queue-middle")
        try tap("撤回消息")
        XCTAssertTrue(second.waitForNonExistence(timeout: 12))
        XCTAssertEqual(rows.count, 2)
        XCTAssertTrue(app.staticTexts["正在撤回…"].firstMatch.waitForNonExistence(timeout: 10))
        capture("touch-queue-two")
        try tap("关闭")
        try tap("返回")
        try tap("sessions.row")
        XCTAssertTrue(header.waitForExistence(timeout: 20))
        header.tap()
        XCTAssertTrue(app.staticTexts["排队消息"].firstMatch.waitForExistence(timeout: 6))
        XCTAssertEqual(rows.count, 2)
        XCTAssertFalse(second.exists)
        print("PASS queue preview, expansion, middle recall and reopen")
        rows.element(boundBy: 0).tap()
        try tap("编辑消息")
        let editor = app.descendants(matching: .any)["session.queue.editor"].firstMatch
        XCTAssertTrue(editor.waitForExistence(timeout: 6))
        editor.coordinate(withNormalizedOffset: CGVector(dx: 0.93, dy: 0.5)).tap()
        editor.typeText(" 2026")
        capture("touch-queue-edit")
        try tap("保存")
        XCTAssertTrue(editor.waitForNonExistence(timeout: 16))
        let saved = expectation(for: NSPredicate(format: "label CONTAINS %@", "2026"),
                                evaluatedWith: rows.element(boundBy: 0))
        wait(for: [saved], timeout: 15)
        rows.element(boundBy: 0).tap()
        try tap("下移")
        let moved = rows.element(boundBy: 1)
        let changed = expectation(for: NSPredicate(format: "label CONTAINS %@", "2026"), evaluatedWith: moved)
        wait(for: [changed], timeout: 15)
        capture("touch-queue-moved")
        try tap("关闭")
        XCTAssertTrue(button("拒绝").waitForExistence(timeout: 8))
        XCTAssertFalse(button("取消请求").exists)
        XCTAssertFalse(button("查看待确认请求").exists)
        XCTAssertFalse(button("停止执行").exists)
        try tap("拒绝")
        try tap("确认拒绝")
        XCTAssertTrue(button("停止执行").waitForExistence(timeout: 14))
        try tap("停止执行")
        XCTAssertTrue(button("停止执行").waitForNonExistence(timeout: 14))
        XCTAssertTrue(header.waitForExistence(timeout: 15))
        header.tap()
        XCTAssertTrue(rows.element(boundBy: 0).waitForExistence(timeout: 8))
        rows.element(boundBy: 0).tap()
        XCTAssertTrue(button("立即开始").waitForExistence(timeout: 8))
        capture("touch-queue-start")
        try tap("立即开始")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "最后整理成一份简报")).firstMatch.waitForNonExistence(timeout: 15))
        print("PASS queue edit, reorder, interrupt and explicit start")
    }

    func testAutomationControls() throws {
        try start()
        func open(_ index: Int) throws {
            let row = app.buttons.matching(identifier: "sessions.row").element(boundBy: index)
            XCTAssertTrue(row.waitForExistence(timeout: 18))
            row.tap()
        }
        try open(0)
        XCTAssertTrue(button("session.queue").waitForExistence(timeout: 24))
        try tap("session.queue")
        let queued = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "12 乘 12")).firstMatch
        XCTAssertTrue(queued.waitForExistence(timeout: 6))
        queued.tap()
        XCTAssertTrue(button("撤回消息").waitForExistence(timeout: 8))
        capture("touch-queue-recall")
        try tap("撤回消息")
        XCTAssertTrue(button("session.queue").waitForNonExistence(timeout: 12))
        try tap("返回")
        // A scheduled Turn can reorder the Sessions while the queue is open.
        var remaining = ["session.goal", "session.loop"]
        for index in [1, 2, 1, 0] where !remaining.isEmpty {
            try open(index)
            let pill = app.buttons.matching(NSPredicate(format: "identifier IN %@", remaining)).firstMatch
            guard pill.waitForExistence(timeout: 8) else {
                try tap("返回")
                continue
            }
            let selected = pill.identifier
            let kind = selected == "session.goal" ? "goal" : "loop"
            let label = kind == "goal" ? "取消目标" : "停止循环"
            remaining.removeAll { $0 == selected }
            pill.tap()
            XCTAssertTrue(button(label).waitForExistence(timeout: 8))
            capture("touch-" + kind + "-actions")
            try tap(label)
            XCTAssertTrue(app.staticTexts[label + "？"].firstMatch.waitForExistence(timeout: 6))
            capture("touch-" + kind + "-confirm")
            try tap(label)
            XCTAssertTrue(button(selected).waitForNonExistence(timeout: 16))
            XCTAssertFalse(button("session.automation").exists)
            try tap("返回")
        }
        XCTAssertTrue(remaining.isEmpty)
    }

    func testSwarmControls() throws {
        try start()
        let latest = app.descendants(matching: .any)["sessions.row"].firstMatch
        XCTAssertTrue(latest.waitForExistence(timeout: 22))
        latest.tap()
        XCTAssertTrue(button("session.swarm").waitForExistence(timeout: 22))
        try tap("session.swarm")
        let edit = button("session.swarm.edit")
        XCTAssertTrue(edit.waitForExistence(timeout: 8))
        capture("touch-swarm-ready")
        try tap("session.swarm.edit")
        let field = app.descendants(matching: .any)["session.swarm.responsibility.0"].firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 8))
        capture("touch-swarm-edit")
        field.tap()
        field.typeText(" iOS")
        let save = button("session.swarm.save")
        XCTAssertTrue(save.wait(for: \.isEnabled, toEqual: true, timeout: 6))
        save.tap()
        XCTAssertTrue(save.waitForNonExistence(timeout: 20))
        XCTAssertTrue(edit.waitForExistence(timeout: 9))
        try tap("session.swarm.edit")
        XCTAssertTrue(field.waitForExistence(timeout: 8))
        XCTAssertTrue((field.value as? String)?.contains("iOS") == true)
        capture("touch-swarm-saved")
        try tap("取消")
        try tap("session.swarm.confirm")
        XCTAssertTrue(edit.waitForNonExistence(timeout: 16))
        XCTAssertTrue(app.staticTexts["进行中"].firstMatch.waitForExistence(timeout: 8))
        capture("touch-swarm-running")
        try tap("session.swarm.cancel")
        XCTAssertTrue(app.staticTexts["已取消"].firstMatch.waitForExistence(timeout: 35))
        XCTAssertFalse(button("session.swarm.cancel").exists)
        capture("touch-swarm-cancelled")
    }

    func testSessionSwarm() throws {
        try start()
        let latest = app.descendants(matching: .any)["sessions.row"].firstMatch
        XCTAssertTrue(latest.waitForExistence(timeout: 18))
        latest.tap()
        let pill = button("session.swarm")
        XCTAssertTrue(pill.waitForExistence(timeout: 20))
        pill.tap()
        XCTAssertTrue(app.staticTexts["等待确认方案"].waitForExistence(timeout: 6))
        capture("touch-swarm-plan")
        try tap("切换 Swarm 任务")
        let previous = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "20 字")).firstMatch
        XCTAssertTrue(previous.waitForExistence(timeout: 5))
        previous.tap()
        try tap("session.swarm.board")
        XCTAssertTrue(app.staticTexts["Swarm 看板"].waitForExistence(timeout: 6))
        XCTAssertTrue(app.descendants(matching: .any)["session.swarm.post"].firstMatch.waitForExistence(timeout: 15))
        capture("touch-swarm-board")
        try tap("activity.panel.back")
        XCTAssertTrue(button("session.swarm.board").waitForExistence(timeout: 4))
    }

    func testTeamScrollAndStop() throws {
        try start()
        try tap("sessions.agents")
        let team = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "teams.team.")).firstMatch
        XCTAssertTrue(team.waitForExistence(timeout: 15))
        team.tap()
        try tap("teams.member.nova")
        let last = app.staticTexts["最后一项要检查什么？"].firstMatch
        let jump = button("session.jumpToLatest")
        XCTAssertTrue(last.waitForExistence(timeout: 15))
        capture("touch-team-open")
        XCTAssertTrue(last.isHittable)
        XCTAssertFalse(jump.isHittable)
        app.swipeDown()
        capture("touch-team-history")
        try tap("session.jumpToLatest")
        capture("touch-team-bottom")
        XCTAssertTrue(last.isHittable)
        XCTAssertFalse(jump.isHittable)
        app.swipeDown()
        app.navigationBars.buttons.firstMatch.tap()
        try tap("teams.member.nova")
        XCTAssertTrue(last.waitForExistence(timeout: 15))
        capture("touch-team-reopen")
        XCTAssertTrue(last.isHittable)
        let input = app.descendants(matching: .any)["team.chat.input"].firstMatch
        input.tap()
        input.typeText("Check mobile")
        try tap("team.chat.send")
        let stop = button("team.chat.stop")
        XCTAssertTrue(stop.waitForExistence(timeout: 15))
        capture("touch-team-busy")
        try tap("team.chat.stop")
        let confirm = app.buttons.matching(NSPredicate(format: "label == %@ AND identifier != %@",
                                                        "停止执行", "team.chat.stop")).firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 4))
        confirm.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 15))
        capture("touch-team-interrupted")
    }

    func testAgentTeams() throws {
        try start()
        try tap("sessions.agents")
        let team = "teams.team.team-studio"
        XCTAssertTrue(button(team).waitForExistence(timeout: 15))
        capture("touch-teams")
        try tap(team)
        XCTAssertTrue(button("teams.member.milo").waitForExistence(timeout: 12))
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "性能优化"))
            .firstMatch.waitForExistence(timeout: 12))
        capture("touch-roster")
        try tap("teams.addMember")
        XCTAssertTrue(app.textFields["teams.memberName"].waitForExistence(timeout: 8))
        Thread.sleep(forTimeInterval: 1)
        capture("touch-member")
        try tap("取消")
        try tap("teams.member.milo")
        XCTAssertTrue(button("team.chat.more").waitForExistence(timeout: 15))
        let link = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "team.chat.exchange.")).firstMatch
        let exchanged = link.waitForExistence(timeout: 15)
        capture("touch-conversation")
        func back() {
            app.navigationBars.buttons.firstMatch.tap()
            Thread.sleep(forTimeInterval: 0.6)
        }
        if exchanged {
            link.tap()
            XCTAssertTrue(app.navigationBars["协作消息"].waitForExistence(timeout: 6))
            XCTAssertTrue(app.descendants(matching: .any)["team.chat.message.1"].firstMatch.waitForExistence(timeout: 12))
            let first = app.descendants(matching: .any)["team.chat.message.0"].firstMatch
            let reply = app.descendants(matching: .any)["team.chat.message.1"].firstMatch
            XCTAssertEqual(first.label, "Milo")
            XCTAssertEqual(reply.label, "Nova")
            XCTAssertTrue(button("team.chat.direct.nova").exists)
            capture("touch-exchange")
            back()
        }
        try tap("team.chat.activity")
        capture("touch-activity")
        back()
        try tap("team.chat.peers")
        try tap("team.chat.recipient.nova")
        try tap("team.chat.recipient.echo")
        XCTAssertTrue(button("team.chat.forward").waitForExistence(timeout: 3))
        capture("touch-peers")
        try tap("team.chat.closePeers")
        for (key, title) in [("work", "工作记录"), ("routines", "例行任务")] {
            try tap("team.chat.more")
            try tap(button("team.chat." + key).exists ? "team.chat." + key : title)
            XCTAssertTrue(app.navigationBars[title].waitForExistence(timeout: 5))
            Thread.sleep(forTimeInterval: 1)
            capture("touch-" + key)
            if key == "work" {
                let task = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "team.chat.task.")).firstMatch
                if task.waitForExistence(timeout: 3) {
                    task.tap()
                    XCTAssertTrue(app.navigationBars["任务详情"].waitForExistence(timeout: 8))
                    XCTAssertTrue(app.staticTexts["team.chat.task.status"].waitForExistence(timeout: 10))
                    capture("touch-task")
                    back()
                } else { XCTFail("No bound work") }
            }
            back()
        }
        XCTAssertTrue(exchanged, "No server-issued exchange link")
        let input = app.descendants(matching: .any)["team.chat.input"].firstMatch
        input.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        XCTAssertFalse(button("team.chat.closePeers").exists)
        let intro = button("Continue")
        if intro.waitForExistence(timeout: 2) { intro.tap() }
        input.typeText("Reply with only the word Ready")
        let send = button("team.chat.send")
        XCTAssertTrue(send.wait(for: \.isEnabled, toEqual: true, timeout: 10))
        try tap("team.chat.send")
        let reply = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH[c] %@", "Ready")).firstMatch
        let received = reply.waitForExistence(timeout: 24)
        capture("touch-reply")
        XCTAssertTrue(received)
    }

    func testDock() throws {
        try start()
        try tap("sessions.agents")
        XCTAssertTrue(button("sessions.agents").isSelected)
        try tap("sessions.tools")
        for name in ["projects", "files", "plugins", "memory", "automation", "computers"] {
            XCTAssertTrue(button("workspace." + name).waitForExistence(timeout: 3))
        }
        capture("touch-grid-agents")
        try tap("关闭")
        XCTAssertTrue(button("sessions.agents").isSelected)
        try tap("sessions.home")
        try tap("sessions.tools")
        capture("touch-grid-home")
        print("PASS W01 grid on both tabs")
        try tap("workspace.computers")
        XCTAssertTrue(button("computers.all").waitForExistence(timeout: 6))
        capture("touch-computers")
        let current = app.buttons.matching(identifier: "computers.online").matching(NSPredicate(format: "selected == YES")).firstMatch
        XCTAssertTrue(current.isHittable)
        current.tap()
        XCTAssertTrue(button("computers.all").waitForNonExistence(timeout: 4))
        try tap("sessions.tools")
        try tap("workspace.settings")
        XCTAssertTrue(button("settings.appearance").waitForExistence(timeout: 8))
        capture("touch-settings")
        print("PASS W02 device and settings")
    }

    // XCTest can briefly dismiss the software keyboard while injecting text.
    // Wait for the composer to return to its focused position before resolving a tap.
    private func typeForSend(_ text: String, in field: XCUIElement) throws -> XCUIElement {
        let send = button("session.send")
        let restingY = send.frame.midY
        field.tap()
        let focusedY = send.frame.midY
        field.typeText(text)
        let deadline = ProcessInfo.processInfo.systemUptime + 8
        var previous = CGRect.null
        var stableSince = ProcessInfo.processInfo.systemUptime
        while ProcessInfo.processInfo.systemUptime < deadline {
            let frame = send.frame
            let now = ProcessInfo.processInfo.systemUptime
            // The candidate bar may change height after text injection. Distinguish
            // the raised composer from the docked one without requiring exact Y.
            let keyboardReturned = frame.midY <= (restingY + focusedY) / 2
            if frame != previous || !keyboardReturned || !send.isEnabled || !send.isHittable {
                stableSince = now
                previous = frame
            } else if now - stableSince >= 0.5 {
                return send
            }
            Thread.sleep(forTimeInterval: 0.1)
        }
        capture("failed-composer-layout")
        throw NSError(domain: "Navigation: send button did not settle", code: 3)
    }

    func testSingleSendAfterKeyboardTransition() throws {
        guard ProcessInfo.processInfo.environment["TALOS_IOS_DISPOSABLE_ACTIONS"] == "1" else {
            throw XCTSkip("Requires an isolated Computer with inherited full access")
        }
        try start()
        try tap("sessions.compose")
        let input = app.descendants(matching: .any)["session.message"].firstMatch
        XCTAssertTrue(input.waitForExistence(timeout: 10))
        XCTAssertFalse(button("session.send").isEnabled)
        let send = try typeForSend("Reply with only 814. Do not use tools.", in: input)
        send.tap()
        XCTAssertTrue(app.staticTexts["814"].firstMatch.waitForExistence(timeout: 35))
        XCTAssertFalse(button("session.send").isEnabled)
        capture("touch-keyboard-single-send")
    }

    func renameOpenSession(_ title: String) throws {
        try tap("重命名")
        let alert = app.alerts.firstMatch
        XCTAssertTrue(alert.waitForExistence(timeout: 5))
        let field = alert.textFields.firstMatch
        let original = try XCTUnwrap(field.value as? String)
        XCTAssertFalse(alert.buttons["保存"].isEnabled)
        alert.buttons["取消"].tap()
        try tap("更多")
        try tap("重命名")
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        XCTAssertEqual(field.value as? String, original)
        field.tap()
        field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: original.count))
        XCTAssertFalse(alert.buttons["保存"].isEnabled)
        field.typeText(title)
        capture("touch-rename")
        alert.buttons["保存"].tap()
        let header = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", title)).firstMatch
        XCTAssertTrue(header.waitForExistence(timeout: 10))
        capture("touch-renamed")
    }

    func testSessionActions() throws {
        guard ProcessInfo.processInfo.environment["TALOS_IOS_DISPOSABLE_ACTIONS"] == "1" else {
            throw XCTSkip("Requires an empty isolated Computer with inherited full access")
        }
        try start()
        let rows = app.buttons.matching(identifier: "sessions.row")
        XCTAssertEqual(rows.count, 0, "Only run against an empty disposable Computer")
        try tap("sessions.compose")
        let input = app.descendants(matching: .any)["session.message"].firstMatch
        XCTAssertTrue(input.waitForExistence(timeout: 10))
        let send = try typeForSend("Reply only TalosTest. Do not use tools.", in: input)
        capture("touch-default")
        XCTAssertTrue(send.isEnabled)
        send.tap()
        XCTAssertTrue(app.staticTexts["TalosTest"].firstMatch.waitForExistence(timeout: 35))
        capture("touch-session")
        let edge = app.coordinate(withNormalizedOffset: CGVector(dx: 0.002, dy: 0.48))
        edge.press(forDuration: 0.08, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.50)))
        capture("touch-return")
        XCTAssertTrue(button("sessions.home").waitForExistence(timeout: 8))
        XCTAssertTrue(rows.firstMatch.waitForExistence(timeout: 10))
        XCTAssertEqual(rows.count, 1)
        let row = rows.firstMatch
        let origin = row.coordinate(withNormalizedOffset: CGVector(dx: 0.76, dy: 0.5))
        origin.press(forDuration: 0.06, thenDragTo: row.coordinate(withNormalizedOffset: CGVector(dx: 0.38, dy: 0.5)))
        capture("touch-after-swipe")
        XCTAssertTrue(row.exists)
        row.swipeLeft()
        XCTAssertTrue(row.exists)
        XCTAssertFalse(button("删除").exists)
        XCTAssertFalse(button("置顶").exists)
        rows.firstMatch.press(forDuration: 1)
        capture("touch-long-press")
        XCTAssertFalse(button("删除").exists)
        XCTAssertTrue(button("置顶").waitForExistence(timeout: 4))
        XCTAssertTrue(button("复制会话 ID").exists)
        try tap("重命名")
        let previewAlert = app.alerts.firstMatch
        XCTAssertTrue(previewAlert.textFields.firstMatch.waitForExistence(timeout: 4))
        previewAlert.buttons["取消"].tap()
        XCTAssertTrue(row.waitForExistence(timeout: 4))
        row.tap()
        XCTAssertTrue(app.staticTexts["TalosTest"].firstMatch.waitForExistence(timeout: 10))
        try tap("更多")
        XCTAssertTrue(button("置顶").waitForExistence(timeout: 8))
        capture("touch-detail-actions")
        try renameOpenSession("Session review")
        try tap("更多")
        try tap("置顶")
        XCTAssertTrue(button("更多").waitForExistence(timeout: 8))
        edge.press(forDuration: 0.08, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.50)))
        let pinned = button("置顶会话")
        XCTAssertTrue(pinned.waitForExistence(timeout: 8))
        XCTAssertTrue(rows.firstMatch.label.contains("Session review"))
        pinned.tap()
        XCTAssertFalse(rows.firstMatch.exists)
        pinned.tap()
        XCTAssertTrue(rows.firstMatch.waitForExistence(timeout: 3))
        capture("touch-pinned")
        // Refresh the server-backed list before opening the conversation.
        let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35))
        start.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.85)))
        XCTAssertTrue(pinned.waitForExistence(timeout: 8))
        XCTAssertEqual(rows.count, 1)
        rows.firstMatch.tap()
        XCTAssertTrue(button("更多").waitForExistence(timeout: 10))
        try tap("更多")
        XCTAssertTrue(button("取消置顶").waitForExistence(timeout: 8))
        XCTAssertTrue(button("取消置顶").isEnabled)
        capture("touch-detail-pinned")
        try tap("复制会话 ID")
        XCTAssertTrue(button("复制会话 ID").waitForNonExistence(timeout: 8))
        try tap("更多")
        try tap("取消置顶")
        XCTAssertTrue(button("取消置顶").waitForNonExistence(timeout: 8))
        try tap("更多")
        XCTAssertTrue(button("置顶").waitForExistence(timeout: 8))
        try tap("模型与权限")
        XCTAssertTrue(app.staticTexts["模型与权限"].firstMatch.waitForExistence(timeout: 8))
        try tap("关闭")
        try tap("更多")
        XCTAssertTrue(button("置顶").waitForExistence(timeout: 8))
        try tap("删除")
        let alert = app.alerts.firstMatch
        XCTAssertTrue(alert.waitForExistence(timeout: 8))
        XCTAssertTrue(alert.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Docker Touch")).firstMatch.exists)
        capture("touch-delete")
        alert.buttons["取消"].tap()
        XCTAssertTrue(button("更多").waitForExistence(timeout: 8))
        XCTAssertTrue(app.staticTexts["TalosTest"].firstMatch.waitForExistence(timeout: 8))
        try tap("更多")
        XCTAssertTrue(button("置顶").waitForExistence(timeout: 8))
        try tap("删除")
        XCTAssertTrue(alert.waitForExistence(timeout: 8))
        alert.buttons["删除"].tap()
        XCTAssertTrue(rows.firstMatch.waitForNonExistence(timeout: 10))
        XCTAssertTrue(button("sessions.home").waitForExistence(timeout: 10))
        XCTAssertEqual(rows.count, 0)
        capture("touch-deleted")
    }

    func testDraftMode() throws {
        try start()
        try tap("sessions.compose")
        let input = app.descendants(matching: .any)["session.message"].firstMatch
        XCTAssertTrue(input.waitForExistence(timeout: 10))
        XCTAssertFalse(button("session.scope").exists)
        let mode = button("session.draftMode")
        XCTAssertFalse(mode.exists)
        try tap("session.mode")
        let goal = button("Goal")
        XCTAssertTrue(goal.waitForExistence(timeout: 6))
        if button("照片").exists {
            XCTAssertTrue(button("相机").exists)
            #if targetEnvironment(simulator)
            XCTAssertFalse(button("相机").isEnabled)
            #endif
            XCTAssertTrue(button("已有文件").exists)
        }
        goal.tap()
        XCTAssertTrue(mode.waitForExistence(timeout: 8))
        let model = button("session.model")
        XCTAssertGreaterThan(mode.frame.midX, model.frame.midX)
        XCTAssertEqual(mode.frame.midY, model.frame.midY, accuracy: 2)
        XCTAssertTrue(mode.label.contains("Goal"))
        capture("touch-goal-inline")
        try tap("session.mode")
        let loop = button("Loop")
        XCTAssertTrue(loop.waitForExistence(timeout: 6))
        XCTAssertTrue(goal.isSelected)
        XCTAssertFalse(loop.isSelected)
        capture("touch-mode-actions")
        loop.tap()
        let changed = expectation(for: NSPredicate(format: "label CONTAINS %@", "Loop"), evaluatedWith: mode)
        wait(for: [changed], timeout: 6)
        XCTAssertEqual(app.buttons.matching(identifier: "session.draftMode").count, 1)
        XCTAssertEqual(mode.frame.midY, model.frame.midY, accuracy: 2)
        capture("touch-loop-inline")
        try tap("session.mode")
        XCTAssertTrue(goal.waitForExistence(timeout: 6))
        XCTAssertTrue(loop.isSelected)
        XCTAssertFalse(goal.isSelected)
        goal.tap()
        let restored = expectation(for: NSPredicate(format: "label CONTAINS %@", "Goal"), evaluatedWith: mode)
        wait(for: [restored], timeout: 6)
        XCTAssertEqual(app.buttons.matching(identifier: "session.draftMode").count, 1)
        if input.value as? String != "Mobile QA" {
            input.tap()
            input.typeText("Mobile QA")
        }
        mode.tap()
        XCTAssertTrue(mode.waitForNonExistence(timeout: 6))
        XCTAssertEqual(input.value as? String, "Mobile QA")
        capture("touch-mode-off")
        try tap("session.mode")
        try tap("Goal")
        XCTAssertTrue(mode.waitForExistence(timeout: 6))
        try tap("session.mode")
        try tap("Goal")
        XCTAssertTrue(mode.waitForNonExistence(timeout: 6))
        XCTAssertEqual(input.value as? String, "Mobile QA")
        input.tap()
        input.typeText("/goal")
        XCTAssertFalse(button("session.command.goal").exists)
        input.typeText(" /go")
        try tap("session.command.goal")
        XCTAssertTrue(mode.waitForExistence(timeout: 6))
        XCTAssertEqual(input.value as? String, "Mobile QA/goal ")
        mode.tap()
        try tap("session.mode")
        try tap("插件")
        XCTAssertTrue(app.navigationBars["插件技能"].waitForExistence(timeout: 6))
        try tap("取消")
        XCTAssertEqual(input.value as? String, "Mobile QA/goal ")
    }

    func testPreferences() throws {
        try start()
        try tap("sessions.compose")
        let input = app.descendants(matching: .any)["session.message"].firstMatch
        XCTAssertTrue(input.waitForExistence(timeout: 8))
        input.tap()
        XCTAssertFalse(button("session.scope").exists)
        input.typeText("Mobile QA")
        capture("touch-keyboard")
        try tap("更多")
        capture("touch-more")
        try tap("选择会话范围")
        capture("touch-scope")
        try tap("关闭")
        try tap("返回")
        print("PASS H01 accessible dock and compose")
        try tap("sessions.tools")
        try tap("workspace.settings")
        try tap("settings.appearance")
        for mode in ["light", "system", "dark"] {
            try tap("settings.appearance." + mode)
            capture("touch-" + mode)
            XCTAssertTrue(button("settings.appearance." + mode).isSelected)
        }
        app.navigationBars.buttons.firstMatch.tap()
        try tap("settings.language")
        for language in ["system", "zh-Hans", "en"] {
            try tap("settings.language." + language)
            capture("touch-lang-" + language)
            XCTAssertTrue(button("settings.language." + language).isSelected)
        }
        XCTAssertTrue(app.navigationBars["Language"].exists)
        app.terminate()
        try connect()
        XCTAssertEqual(button("sessions.home").label, "Home")
        try tap("sessions.tools")
        try tap("workspace.settings")
        capture("touch-english")
        try tap("settings.language")
        try tap("settings.language.zh-Hans")
        app.navigationBars.buttons.firstMatch.tap()
        print("PASS S06 language restart and return")
        try tap("settings.profile")
        XCTAssertTrue(button("profile.settings").waitForExistence(timeout: 8))
        XCTAssertTrue(app.navigationBars["个人中心"].exists)
        capture("touch-profile")
        try tap("profile.usage")
        XCTAssertTrue(button("usage.daily").waitForExistence(timeout: 6))
        XCTAssertTrue(button("usage.daily").isSelected)
        capture("touch-usage")
        try tap("usage.weekly")
        XCTAssertTrue(button("usage.weekly").isSelected)
        capture("touch-usage-weekly")
        try tap("usage.daily")
        app.navigationBars.buttons.firstMatch.tap()
        try tap("profile.settings")
        XCTAssertTrue(button("settings.language").waitForExistence(timeout: 6))
        XCTAssertTrue(button("settings.profile").exists)
        try tap("settings.followUp")
        XCTAssertTrue(button("settings.policy.queue").waitForExistence(timeout: 8))
        capture("touch-policy")
        app.navigationBars.buttons.firstMatch.tap()
        try tap("settings.instructions")
        XCTAssertTrue(app.navigationBars["工作区指令"].waitForExistence(timeout: 6))
        XCTAssertTrue(app.staticTexts["尚未设置工作区指令"].waitForExistence(timeout: 8))
        capture("touch-instructions")
        app.navigationBars.buttons.firstMatch.tap()
        app.navigationBars.buttons.firstMatch.tap()
        try tap("profile.back")
        try tap("sessions.compose")
        XCTAssertTrue(input.waitForExistence(timeout: 6))
        XCTAssertTrue((input.value as? String)?.contains("Mobile QA") == true)
        capture("touch-draft")
        print("PASS S12 settings to profile and dismiss")
        print("PASS S05 draft after appearance changes")
        try tap("更多")
        try tap("连接详情")
        capture("touch-connection")
        try tap("完成")
        try tap("返回")
    }

    func testSearchAndForeground() throws {
        try start()
        try tap("搜索会话")
        let search = app.textFields.firstMatch
        search.tap()
        search.typeText("Talos")
        try tap("sessions.agents")
        try tap("搜索团队或成员")
        search.tap()
        search.typeText("QA")
        capture("touch-agent-search")
        try tap("sessions.home")
        XCTAssertEqual(search.value as? String, "Talos")
        capture("touch-session-search")
        try tap("sessions.home")
        XCTAssertTrue(search.waitForNonExistence(timeout: 4))
        print("PASS H02 independent search and Home reset")
        XCUIDevice.shared.press(.home)
        app.activate()
        XCTAssertTrue(button("sessions.tools").waitForExistence(timeout: 10))
        try tap("sessions.tools")
        try tap("workspace.files")
        XCTAssertTrue(app.staticTexts["暂无可用文件"].waitForExistence(timeout: 12))
        capture("touch-files")
    }

    func testExistingConversation() throws {
        try start()
        try tap("sessions.row")
        try tap("更多")
        capture("touch-existing-more")
        try tap("新会话")
        XCTAssertTrue(app.descendants(matching: .any)["session.message"].firstMatch.waitForExistence(timeout: 8))
        capture("touch-same-scope")
        print("PASS R10 compose from existing Session")
        try tap("session.mode")
        capture("touch-choices")
        if button("已有文件").exists {
            try tap("已有文件")
            XCTAssertTrue(app.navigationBars["已有文件"].waitForExistence(timeout: 6))
            try tap("关闭")
            XCTAssertTrue(app.navigationBars["已有文件"].waitForNonExistence(timeout: 6))
            try tap("session.mode")
        }
        if button("照片").waitForExistence(timeout: 2) {
            try tap("照片")
            let loading = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "正在载入")).firstMatch
            Thread.sleep(forTimeInterval: 2)
            if loading.exists { XCTAssertTrue(loading.waitForNonExistence(timeout: 12)) }
            capture("touch-photos")
            app.swipeDown()
        }
    }

    func testAccessibility() throws {
        guard ProcessInfo.processInfo.environment["TALOS_UI_ACCEPTANCE"] == "1" else {
            throw XCTSkip("Public Simulator acceptance only")
        }
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-AppleLocale", "zh_CN",
                               "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        try connect()
        try tap("sessions.tools")
        XCTAssertTrue(button("workspace.projects").waitForExistence(timeout: 5))
        capture("touch-accessibility")
        if #available(iOS 17.0, *) {
            try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion])
        }
        print("PASS Q01 workspace accessibility audit")
    }

    func testSignInRotation() throws {
        guard ProcessInfo.processInfo.environment["TALOS_SIGNED_OUT_QA"] == "1" else {
            throw XCTSkip("Requires a signed-out review Simulator")
        }
        let device = XCUIDevice.shared
        defer { device.orientation = .portrait }
        device.orientation = .portrait
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-AppleLocale", "zh_CN"]
        app.launch()
        let signIn = button("login.start")
        XCTAssertTrue(signIn.waitForExistence(timeout: 10))
        for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
            device.orientation = orientation
            let deadline = Date().addingTimeInterval(6)
            repeat {
                let frame = app.frame
                if (frame.width > frame.height) == orientation.isLandscape,
                   frame.contains(signIn.frame), signIn.isHittable { break }
                Thread.sleep(forTimeInterval: 0.15)
            } while Date() < deadline
            let frame = app.frame
            XCTAssertEqual(frame.width > frame.height, orientation.isLandscape, "App frame: \(frame)")
            XCTAssertTrue(signIn.isHittable)
            XCTAssertTrue(frame.contains(signIn.frame), "Sign-in frame: \(signIn.frame)")
            // The compositor finishes the rotation after the accessibility frame updates.
            Thread.sleep(forTimeInterval: 1.0)
            let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
            shot.name = orientation.isLandscape ? "sign-in-landscape" : "sign-in-portrait"
            shot.lifetime = .keepAlways
            add(shot)
        }
    }

    func testSignInAccessibility() throws {
        guard ProcessInfo.processInfo.environment["TALOS_SIGNED_OUT_QA"] == "1" else {
            throw XCTSkip("Requires a signed-out review Simulator")
        }
        app.launchArguments = ["-AppleLanguages", "(en)", "-AppleLocale", "en_US",
                               "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        app.launch()
        XCTAssertTrue(button("login.start").waitForExistence(timeout: 10))
        capture("touch-sign-in-accessibility")
        if #available(iOS 17.0, *) {
            try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion, .textClipped])
        }
    }

    func testBrowserReopen() throws {
        guard ProcessInfo.processInfo.environment["TALOS_SIGNED_OUT_QA"] == "1" else {
            throw XCTSkip("Requires a signed-out review Simulator")
        }
        app.launchArguments = ["-AppleLanguages", "(zh-Hans)", "-AppleLocale", "zh_CN"]
        app.launch()
        try tap("没有账号？创建账号")
        let browser = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        XCTAssertTrue(browser.wait(for: .runningForeground, timeout: 20))
        app.activate()
        try tap("重新打开登录页")
        XCTAssertTrue(browser.wait(for: .runningForeground, timeout: 10))
        app.activate()
        try tap("取消登录")
        XCTAssertTrue(button("login.start").waitForExistence(timeout: 5))
        capture("touch-cancelled")
        print("PASS D02 real browser registration entry, reopen and cancellation")
    }
}

extension NavigationTests {
    /// Opt-in only. The disposable directory contains a cloud and a red panda.
    private func openAvatarTeam() throws {
        guard ProcessInfo.processInfo.environment["TALOS_AVATAR_ACCEPTANCE"] == "1" else {
            throw XCTSkip("Requires a seeded team on an isolated Computer")
        }
        try start()
        try tap("sessions.agents")
        let team = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "teams.team.")).firstMatch
        XCTAssertTrue(team.waitForExistence(timeout: 20))
        team.tap()
        XCTAssertTrue(button("teams.member.cloud").waitForExistence(timeout: 15))
    }

    func testAgentAvatarEditor() throws {
        try openAvatarTeam()
        capture("avatar-roster")
        try tap("teams.manage.cloud")
        let edit = button("teams.edit.cloud")
        if edit.waitForExistence(timeout: 2) { edit.tap() } else { try tap("编辑成员") }
        let avatar = button("teams.avatar")
        XCTAssertTrue(avatar.waitForExistence(timeout: 15))
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "enabled == true"), object: avatar)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 15), .completed)
        avatar.tap()
        capture("avatar-editor")
        for state in ["thinking", "working", "waiting", "completed", "failed"] {
            let choice = button("teams.avatar.state." + state)
            if choice.exists && !choice.isHittable { app.swipeUp() }
            try tap("teams.avatar.state." + state)
            capture("avatar-" + state)
        }
        try tap("角色")
        try tap("teams.avatar.character.talosCat")
        capture("avatar-character")
        try tap("teams.avatar.done")
        try tap("teams.saveMember")
        XCTAssertTrue(button("teams.member.cloud").waitForExistence(timeout: 20))
        capture("avatar-saved")
    }

    func testAgentAvatarLiveTurn() throws {
        try openAvatarTeam()
        try tap("teams.member.panda")
        let input = app.descendants(matching: .any)["team.chat.input"].firstMatch
        XCTAssertTrue(input.waitForExistence(timeout: 20))
        input.tap()
        input.typeText("Review the latest mobile build")
        try tap("team.chat.send")
        let stop = button("team.chat.stop")
        XCTAssertTrue(stop.waitForExistence(timeout: 15))
        capture("avatar-live")
        XCTAssertTrue(stop.waitForNonExistence(timeout: 45))
        let reply = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "请先检查登录")).firstMatch
        XCTAssertTrue(reply.waitForExistence(timeout: 10))
        capture("avatar-replied")
    }
}
