package love.talos.sdk

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.*
import kotlinx.serialization.Serializable
import love.talos.sdk.Projection.Change
import love.talos.sdk.TalosException.Reason.NETWORK
import love.talos.sdk.TalosException.Reason.UNAVAILABLE
import kotlin.random.Random

@Serializable
private class Replay(val events: List<Record>, val nextCursor: String? = null)

internal class Timeline(private val http: Transport, private val sessionId: String) {
    private suspend fun history(cursor: String? = null): History {
        val query = mapOf("sort" to "desc", "limit" to "20", "cursor" to cursor)
        return http.api.sessionHistory((query + ("sessionId" to sessionId)).asParams()).read<History>()
    }

    suspend fun older(cursor: String): Snapshot {
        if (cursor.isBlank()) fail(TalosException.Reason.INVALID_REQUEST)
        val page = history(cursor)
        if (page.nextCursor == cursor) fail()
        // An older page cannot replace the active turn or advance the event cursor.
        val inactive = Current(page.historyGeneration, lastCompletedEventSeq = 0)
        return Projection.combine(sessionId, page, inactive)?.snapshot() ?: fail()
    }

    suspend fun load(): Projection {
        // A completion or reset can race these reads. Never pair a live cursor with stale history.
        repeat(2) {
            val history = history()
            val active = http.api.sessionActiveTurn(queryParams("sessionId" to sessionId)).read<Current>()
            Projection.combine(sessionId, history, active)?.let { return it }
        }
        fail()
    }

    fun observe(keepListening: Boolean = false): Flow<Snapshot> = http.subscription(flow<Snapshot> {
        follow(keepListening, publish = { state, reconnecting ->
            val snapshot = state.snapshot()
            emit(if (reconnecting) snapshot.copy(reconnecting = true) else snapshot)
        })
    }.distinctUntilChanged().flowOn(Dispatchers.Default))

    fun cursors(): Flow<String> = http.subscription(flow<String> {
        follow(keepListening = false, publish = { _, _ -> }, advance = { emit(it) })
    }.flowOn(Dispatchers.Default))

    private suspend fun follow(
        keepListening: Boolean,
        publish: suspend (Projection, Boolean) -> Unit,
        advance: suspend (String) -> Unit = {},
    ) {
        var state = load()
        publish(state, false)
        var attempts = 0
        var cursorExpired = false
        while (state.running || keepListening) {
            var termination: String? = null
            var reload = false
            val after = if (cursorExpired) null else state.cursor
            http.events(sessionId, after)
                .catch { error ->
                    if (error !is TalosException) throw error
                    when {
                        error.cursorExpired && after != null -> {
                            cursorExpired = true
                            reload = true
                        }
                        error.reason != NETWORK && error.reason != UNAVAILABLE -> throw error
                    }
                }
                .takeWhile { frame ->
                    when {
                        frame.event == "subscription/terminated" -> {
                            termination = http.terminationReason(decode(frame.data), sessionId)
                            return@takeWhile false
                        }
                        frame.event.startsWith("timeline/") -> {
                            val change = state.applyAndAdvance(decode<Record>(frame.data), advance)
                            when (change) {
                                Change.GAP -> return@takeWhile false
                                Change.RELOAD -> reload = true
                                Change.PUBLISH -> {
                                    attempts = 0
                                    cursorExpired = false
                                    publish(state, false)
                                }
                                Change.IGNORE -> Unit
                            }
                        }
                        frame.event in setOf("session/activeTurnChanged", "automation/changed", "messageQueue/changed") ->
                            reload = true
                    }
                    !reload
                }.collect()

            if (termination == "session_deleted") return
            if (termination == "completed") {
                if (!keepListening) return
                reload = state.running
            }
            if (reload) {
                state = load()
                attempts = 0
                // An expired cursor must not be sent again by the refreshed snapshot.
                if (cursorExpired && state.cursor != after) cursorExpired = false
            } else if (!state.running) {
                // A primary subscription can end normally between turns. Keep
                // the composer available while rechecking the idle baseline.
                // A failed read still propagates to the connection error UI.
                delay(1000)
                state = load()
            } else {
                // EOF and [DONE] are not terminal acknowledgements.
                if (++attempts > 3) fail(NETWORK)
                publish(state, true)
                delay((250L shl (attempts - 1)) + Random.nextLong(150))
                state = try {
                    val previous = state.sequence
                    recover(state, advance).also { if (it.sequence > previous) attempts = 0 }
                } catch (error: TalosException) {
                    if (!error.cursorExpired) throw error
                    cursorExpired = true
                    load()
                }
            }
            publish(state, false)
        }
    }

    private suspend fun Projection.applyAndAdvance(record: Record, advance: suspend (String) -> Unit): Change {
        val previous = sequence
        val change = apply(record)
        // An unrendered notice can advance the cursor even when it doesn't change the snapshot.
        if (sequence > previous) advance(record.eventId)
        return change
    }

    private suspend fun recover(state: Projection, advance: suspend (String) -> Unit): Projection {
        var cursor = state.cursor
        val seen = mutableSetOf<String>()
        do {
            val query = queryParams("sessionId" to sessionId, "afterEventId" to cursor, "replayLimit" to "100")
            val page = http.api.timelineRecover(query).obj("replay").read<Replay>()
            for (record in page.events) {
                when (state.applyAndAdvance(record, advance)) {
                    Change.GAP, Change.RELOAD -> return load()
                    else -> Unit
                }
            }
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !seen.add(cursor))) fail()
        } while (cursor != null)
        return state
    }
}
