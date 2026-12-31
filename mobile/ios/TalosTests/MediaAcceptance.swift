#if targetEnvironment(simulator)
import SwiftUI
import TalosModels
import TalosSDK
import XCTest
@testable import ExecutionFeature
@testable import SessionsFeature
@testable import SessionStorage

extension LiveConnectionsTests {
    private enum MediaError: Error { case admission, history, timeout, unavailable }

    func checkMedia(scope: SessionScope, gateway: GatewayClient, model: SessionModel, run: String, artifacts: Bool = false) async throws {
        var samples: [Data] = []
        var images: [SessionAttachment] = []
        let reader = MessageFiles(scope: scope, projectID: nil)
        for (name, background, foreground) in [
            ("sun.max.fill", UIColor.systemYellow, UIColor.systemOrange),
            ("moon.stars.fill", UIColor.systemIndigo, UIColor.white),
            ("leaf.fill", UIColor.systemMint, UIColor.systemGreen)
        ] {
            let symbol = try XCTUnwrap(UIImage(systemName: name,
                withConfiguration: UIImage.SymbolConfiguration(pointSize: 140)))
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            let bytes = UIGraphicsImageRenderer(size: CGSize(width: 360, height: 280), format: format).pngData { ctx in
                background.setFill()
                ctx.fill(CGRect(x: 0, y: 0, width: 360, height: 280))
                symbol.withTintColor(foreground, renderingMode: .alwaysOriginal)
                    .draw(in: CGRect(x: 100, y: 60, width: 160, height: 160))
            }
            let file = try await gateway.uploadAttachment(filename: name + ".png", data: bytes, projectID: nil)
            let resolved = try await reader.metadata(.init(id: file.id))
            guard case .image(let data) = try await reader.image(resolved), UIImage(data: data) != nil else {
                throw MediaError.unavailable
            }
            images.append(resolved)
            samples.append(bytes)
        }
        for count in artifacts ? [3] : [1, 3] {
            let chat = ConversationStore(scope: scope, session: nil)
            await chat.loadCatalog()
            guard let choice = ([model] + chat.models).first(where: { $0.supports(images[0]) }) else {
                print("PARTIAL media uploads and previews verified, no configured image model for history")
                return
            }
            chat.selectModel(choice)
            chat.setText(artifacts ? "用 Markdown 二级标题「图标配色」和三条无序列表，简短描述三张图。图标名加粗。" : count == 1 ? "请用一个词描述这张图。" : "请用一句话比较三张图。")
            let files = images.prefix(count)
            for file in files { chat.attach(file) }
            guard chat.canSend else { throw MediaError.admission }
            await chat.send()
            guard let id = chat.sessionID ?? chat.draft.pending?.sessionID else { throw MediaError.admission }
            let deadline = ContinuousClock.now + .seconds(70)
            while true {
                let snapshot = try await gateway.snapshot(sessionID: id)
                if snapshot.activeTurnID == nil, !snapshot.completedTurnIDs.isEmpty {
                    let message = try XCTUnwrap(snapshot.messages.last { $0.role == .user })
                    let references = message.parts.compactMap { part -> String? in
                        if case .fileReference(let id) = part { return id }
                        return nil
                    }
                    guard references == files.map(\.id) else { throw MediaError.history }
                    break
                }
                guard ContinuousClock.now < deadline, !snapshot.waitingForInput else { throw MediaError.timeout }
                try await Task.sleep(for: .milliseconds(500))
            }
            if artifacts {
                let uploads = try await gateway.api.sessionAttachments(sessionID: id)
                XCTAssertEqual(Set(uploads.data.map(\.fileId)), Set(images.map(\.id)))
                print("PASS direct session attachments")
                let summary = Data("""
                # Symbol study

                三个图标使用不同的底色，缩小后也能区分。

                ## 配色
                - **太阳**　暖黄底，橙色图形
                - **月亮**　靛蓝底，白色图形
                - **叶子**　薄荷绿底，绿色图形

                > 图形和底色之间需要保留足够的对比度。

                ## 导出
                使用 `PNG` 格式，保留原始尺寸。

                ```swift
                let size = CGSize(width: 360, height: 280)
                ```
                """.utf8)
                for (index, data) in ([summary] + samples).enumerated() {
                    let name = index == 0 ? "symbols.md" : "symbol-\(index).png"
                    let receipt = try await gateway.api.artifactPublish(.init(
                        dataBase64: data.base64EncodedString(),
                        request: .init(clientRequestId: UUID().uuidString.lowercased(), filename: name,
                                       target: .talos(sessionId: id), title: index == 0 ? .value("图标设计说明") : .absent)))
                    XCTAssertEqual(receipt.sessionId, id)
                }
                let published = try await gateway.api.artifactList(.init(sessionId: .value(id)))
                XCTAssertEqual(published.data.count, 4)
                let scoped = try await gateway.api.sessionAttachments(sessionID: id)
                XCTAssertEqual(Set(scoped.data.map(\.fileId)), Set(images.map(\.id)))
                print("PASS published files excluded from uploaded attachments")
                return
            }
            let session = try await gateway.session(id: id)
            try await render(count == 1 ? "media-single" : "media-gallery", run: run) {
                NavigationStack { SessionConversationView(scope: scope, session: session) }
            }
        }
        try await render("media-preview", run: run) {
            MessageGallery(photos: images, reader: reader, initial: images[1].id)
        }
        print("PASS media uploads, preview bytes and ordered single/multiple history. Gallery rendered at second image.")
    }
}
#endif
