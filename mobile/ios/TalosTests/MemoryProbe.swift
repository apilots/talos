#if targetEnvironment(simulator)
import Foundation
import TalosModels
import TalosSDK
import XCTest

private enum MemoryProbeError: Error {
    case invalidTarget, existingData, unexpectedFile, unexpectedIndex, unexpectedDetail
}

/// Runs before the isolated acceptance runner creates its first Session.
func seedProbeMemory(gateway: GatewayClient, computer: Computer, userID: String) async throws {
    let env = ProcessInfo.processInfo.environment
    guard let run = env["TALOS_IOS_PROBE_RUN"], UUID(uuidString: run) != nil,
          computer.available, UUID(uuidString: computer.id) != nil,
          computer.id == env["TALOS_IOS_PROBE_NODE"], computer.name == env["TALOS_IOS_COMPUTER"],
          !userID.isEmpty, userID.count <= 256, userID.rangeOfCharacter(from: .controlCharacters) == nil
    else { throw MemoryProbeError.invalidTarget }

    let files = try await gateway.api.memoryFileList(.init(limit: .value(1), nodeId: .value(computer.id)))
    guard files.data.isEmpty else { throw MemoryProbeError.existingData }
    let existing = try await gateway.memories(MemoryFilter(), cursor: nil)
    let sessions = try await gateway.recent(cursor: nil)
    guard existing.entries.isEmpty, existing.nextCursor == nil, sessions.sessions.isEmpty, sessions.nextCursor == nil
    else { throw MemoryProbeError.existingData }

    // Same user-authored Dream Memory profile as the Computer workspace acceptance fixture.
    let date = "2026-10-11"
    let occurredAt: Int64 = 1_791_720_000
    let memoryID = "mem_" + run.replacingOccurrences(of: "-", with: "").lowercased()
    let author = String(decoding: try JSONEncoder().encode("user:" + userID), as: UTF8.self)
    let title = "代码审查反馈偏好"
    let body = "审查代码时，先列出影响用户的问题，再给出复现步骤和修改建议。"
    let content = """
    ---
    type: DreamMemory
    title: Dream Memory \(date)
    description: Durable memories formed for \(date).
    tags: [talos, dream-memory]
    status: stable
    generated: { by: \(author), at: 2026-10-11T12:00:00Z }
    ---

    # Dream Memory \(date)

    <!-- talos:dream-memory:start -->

    ## Memories

    <!-- talos:dream-memory:entry key="\(memoryID)" -->
    ### \(title)

    - **Occurred At:** \(occurredAt)
    - **Kind:** preference
    - **Importance:** normal
    - **Durability:** permanent
    - **Archived:** false

    \(body)

    <!-- talos:dream-memory:end -->

    """

    // The Gateway maps a null expected_version to MustNotExist, even if another writer races the check.
    let written = try await gateway.api.memoryFileWrite(.init(
        content: content, date: date, expected_version: .null, nodeId: .value(computer.id)
    ))
    guard written.file.date == date, !written.file.version_token.isEmpty,
          written.file.content.contains(memoryID) else { throw MemoryProbeError.unexpectedFile }

    let page = try await gateway.memories(.init(query: "代码审查", kind: .preference), cursor: nil)
    guard page.entries.count == 1, page.nextCursor == nil,
          let entry = page.entries.first, entry.id == memoryID, entry.nodeID == computer.id,
          entry.kind == .preference, entry.sourceDate == date, entry.title == title
    else { throw MemoryProbeError.unexpectedIndex }
    let detail = try await gateway.memory(entry)
    guard detail.id == memoryID, detail.nodeID == computer.id, detail.title == title, detail.text == body,
          detail.sourceDate == date, detail.occurredAt == occurredAt,
          detail.kind == .preference, detail.importance == .normal
    else { throw MemoryProbeError.unexpectedDetail }
}
#endif
