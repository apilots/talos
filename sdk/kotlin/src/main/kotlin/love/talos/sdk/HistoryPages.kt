package love.talos.sdk

/** Apply a page to the latest snapshot, which may already contain newer SSE events. */
fun Snapshot.prependingHistory(page: Snapshot, cursor: String): Snapshot? {
    if (cursor.isBlank() || olderCursor != cursor || historyGeneration != page.historyGeneration ||
        page.olderCursor == cursor || page.activeTurnId != null ||
        page.completedTurnIds.any { it in completedTurnIds || it == activeTurnId } ||
        page.teamReceipts.any { it.turnId !in page.completedTurnIds } ||
        page.messages.any { it.turnId !in page.completedTurnIds }) return null
    return copy(
        messages = page.messages + messages,
        teamReceipts = page.teamReceipts + teamReceipts,
        completedTurnIds = page.completedTurnIds + completedTurnIds,
        olderCursor = page.olderCursor,
    )
}

/** Keep only a contiguous prefix from the same history generation. The new tail always wins. */
fun Snapshot.preservingHistory(previous: Snapshot?): Snapshot {
    if (previous == null || previous.historyGeneration != historyGeneration || olderCursor == null) return this
    val first = completedTurnIds.firstOrNull() ?: return this
    val earlier = previous.completedTurnIds.toList()
    val offset = earlier.indexOf(first)
    if (offset <= 0 || earlier.drop(offset) != completedTurnIds.take(earlier.size - offset)) return this
    val prefix = earlier.take(offset).toSet()
    if (prefix.any { it == activeTurnId || it in completedTurnIds }) return this
    return copy(
        teamReceipts = previous.teamReceipts.filter { it.turnId in prefix } + teamReceipts,
        messages = previous.messages.filter { it.turnId in prefix } + messages,
        completedTurnIds = prefix + completedTurnIds,
        olderCursor = previous.olderCursor,
    )
}
