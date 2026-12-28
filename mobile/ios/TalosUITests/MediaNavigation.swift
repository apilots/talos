import XCTest

extension NavigationTests {
    func testSessionArtifacts() throws {
        func waitForVisiblePhoto() {
            let loaded = app.images.matching(identifier: "message.gallery.loaded")
            let visible = NSPredicate { _, _ in loaded.allElementsBoundByIndex.contains { $0.isHittable } }
            let check = XCTNSPredicateExpectation(predicate: visible, object: app)
            XCTAssertEqual(XCTWaiter.wait(for: [check], timeout: 20), .completed)
        }
        try start()
        try tap("sessions.row")
        XCTAssertTrue(button("message.photo.3.0").waitForExistence(timeout: 30))
        RunLoop.current.run(until: Date().addingTimeInterval(3))
        capture("touch-markdown-reply")
        let stack = button("artifacts.photo.3.0")
        try tap("更多")
        capture("touch-artifact-menu")
        try tap("子代理")
        XCTAssertTrue(app.staticTexts["暂无子代理"].firstMatch.waitForExistence(timeout: 15))
        capture("touch-subagents")
        try tap("关闭")
        try tap("更多")
        try tap("Swarm")
        XCTAssertTrue(app.staticTexts["暂无 Swarm 任务"].firstMatch.waitForExistence(timeout: 15))
        capture("touch-swarm")
        try tap("关闭")
        try tap("更多")
        try tap("Artifacts")
        let picker = app.segmentedControls.firstMatch
        XCTAssertTrue(picker.waitForExistence(timeout: 10))
        let document = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "symbols.md")).firstMatch
        XCTAssertTrue(document.waitForExistence(timeout: 20))
        XCTAssertTrue(stack.waitForExistence(timeout: 20))
        RunLoop.current.run(until: Date().addingTimeInterval(3))
        XCTAssertTrue(picker.buttons["全部"].isSelected)
        XCTAssertEqual(app.buttons.matching(identifier: "artifacts.photo.3.0").count, 2)
        capture("touch-all")
        picker.buttons["会话产物"].tap()
        XCTAssertTrue(document.waitForExistence(timeout: 10))
        XCTAssertEqual(app.buttons.matching(identifier: "artifacts.photo.3.0").count, 1)
        RunLoop.current.run(until: Date().addingTimeInterval(2))
        capture("touch-published")
        stack.swipeLeft()
        let next = app.descendants(matching: .any)["artifacts.photo.3.1"].firstMatch
        XCTAssertTrue(next.waitForExistence(timeout: 5))
        capture("touch-artifact-second")
        next.tap()
        XCTAssertTrue(app.staticTexts["message.gallery.page.1"].firstMatch.waitForExistence(timeout: 10))
        waitForVisiblePhoto()
        capture("touch-artifact-preview")
        app.swipeLeft()
        XCTAssertTrue(app.staticTexts["message.gallery.page.2"].firstMatch.waitForExistence(timeout: 10))
        waitForVisiblePhoto()
        capture("touch-artifact-next")
        try tap("message.gallery.close")
        document.tap()
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Symbol study")).firstMatch.waitForExistence(timeout: 18))
        XCTAssertFalse(app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "# Symbol study")).firstMatch.exists)
        capture("touch-artifact-document")
        try tap("复制代码")
        XCTAssertTrue(button("已复制").waitForExistence(timeout: 2))
        app.navigationBars["文件预览"].buttons.firstMatch.tap()
        picker.buttons["上传附件"].tap()
        XCTAssertTrue(stack.waitForExistence(timeout: 20))
        XCTAssertFalse(document.exists)
        RunLoop.current.run(until: Date().addingTimeInterval(3))
        capture("touch-uploads")
        stack.tap()
        waitForVisiblePhoto()
        capture("touch-upload-preview")
        try tap("message.gallery.close")
        app.navigationBars["Artifacts"].buttons.firstMatch.tap()
        XCTAssertTrue(button("更多").waitForExistence(timeout: 8))
    }

    func testMessagePhotos() throws {
        try start()
        let latest = app.descendants(matching: .any)["sessions.row"].firstMatch
        XCTAssertTrue(latest.waitForExistence(timeout: 20))
        latest.tap()

        func element(_ id: String) -> XCUIElement {
            app.descendants(matching: .any)[id].firstMatch
        }
        func waitForImage(_ filename: String) {
            let photo = app.images.matching(NSPredicate(
                format: "identifier == %@ AND label == %@", "message.gallery.loaded", filename
            )).firstMatch
            XCTAssertTrue(photo.waitForExistence(timeout: 25))
        }
        let front = element("message.photo.3.0")
        XCTAssertTrue(front.waitForExistence(timeout: 35))
        // Let the remote previews populate before collecting visual evidence.
        RunLoop.current.run(until: Date().addingTimeInterval(3))
        capture("touch-media-stack")
        front.swipeLeft()
        let second = element("message.photo.3.1")
        XCTAssertTrue(second.waitForExistence(timeout: 5))
        XCTAssertFalse(element("message.gallery.close").exists)
        capture("touch-media-second")
        second.tap()
        XCTAssertTrue(element("message.gallery.page.1").waitForExistence(timeout: 8))
        waitForImage("moon.stars.fill.png")
        capture("touch-media-preview")
        app.swipeLeft()
        XCTAssertTrue(element("message.gallery.page.2").waitForExistence(timeout: 8))
        waitForImage("leaf.fill.png")
        capture("touch-media-next")
        app.swipeRight()
        XCTAssertTrue(element("message.gallery.page.1").waitForExistence(timeout: 8))
        try tap("message.gallery.close")
        XCTAssertTrue(second.waitForExistence(timeout: 8))
        XCTAssertTrue(second.isHittable)
        capture("touch-media-return")

        try tap("返回")
        let single = app.buttons.matching(identifier: "sessions.row").element(boundBy: 1)
        XCTAssertTrue(single.waitForExistence(timeout: 12))
        single.tap()
        try tap("message.photo.1.0")
        waitForImage("sun.max.fill.png")
        XCTAssertFalse(element("message.gallery.page.0").exists)
        capture("touch-media-single")
        try tap("message.gallery.close")
    }
}
