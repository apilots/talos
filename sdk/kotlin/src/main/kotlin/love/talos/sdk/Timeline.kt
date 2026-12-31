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
private class Replay(
    val events: List<Record>,
    val nextCursor: String? = null,
    val highWaterMarkEventId: String? = null,
)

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
        // A live snapshot may include records the stream consumer has never received.
        // Bootstrap only from completed history, regardless of the active turn's position.
        val baseline = history()
        var cursor = baseline.lastStableEventId
        var sequence = maxOf(baseline.data.maxOfOrNull { it.completedEventSeq } ?: 0L,
            cursor?.takeIf { it.startsWith("ev_") }?.drop(3)?.toLongOrNull() ?: 0L)

        suspend fun deliver(record: Record) {
            record.event.obj("data").obj("identity").read<Identity>().checked(sessionId)
            if (record.eventId.isBlank()) fail()
            if (record.eventSeq <= sequence || record.eventId == cursor) return
            emit(record.eventId)
            sequence = record.eventSeq
            cursor = record.eventId
        }

        var recoveries = 0
        while (true) {
            val end = readStream(cursor, closeWhenIdle = false) { record ->
                deliver(record)
                true
            }
            if (end == "completed" || end == "session_deleted") break
            backoff(++recoveries)
            replay(cursor).collect { page ->
                page.events.forEach { deliver(it) }
                if (page.nextCursor == null) cursor = page.highWaterMarkEventId ?: cursor
            }
        }
    })

    // Snapshot observers reload on invalidation. Durable consumers only advance
    // when a record is delivered, never on an out-of-band state notification.
    private suspend fun readStream(
        after: String?,
        closeWhenIdle: Boolean? = null,
        expired: (() -> Unit)? = null,
        invalidate: (() -> Unit)? = null,
        accept: suspend (Record) -> Boolean,
    ): String? {
        var termination: String? = null
        http.events(sessionId, after, closeWhenIdle = closeWhenIdle)
            .catch { error ->
                val failure = when (error) {
                    is TalosException -> error
                    is TalosRouteException -> error.toTalosException()
                    else -> throw error
                }
                when {
                    failure.cursorExpired -> if (after != null && expired != null) expired() else throw error
                    failure.reason != NETWORK && failure.reason != UNAVAILABLE -> throw error
                }
            }
            .takeWhile { frame ->
                when {
                    frame.event == "subscription/terminated" -> {
                        termination = http.terminationReason(decode(frame.data), sessionId)
                        false
                    }
                    frame.event.startsWith("timeline/") -> accept(decode(frame.data))
                    invalidate != null && frame.event in setOf(
                        "session/activeTurnChanged", "automation/changed", "messageQueue/changed"
                    ) -> {
                        invalidate()
                        false
                    }
                    else -> true
                }
            }.collect()
        return termination
    }

    private suspend fun follow(
        keepListening: Boolean,
        publish: suspend (Projection, Boolean) -> Unit,
    ) {
        var state = load()
        publish(state, false)
        var attempts = 0
        var cursorExpired = false
        while (state.running || keepListening) {
            var reload = false
            val after = if (cursorExpired) null else state.cursor
            val termination = readStream(
                after,
                expired = { cursorExpired = true; reload = true },
                invalidate = { reload = true },
            ) { record ->
                when (state.apply(record)) {
                    Change.GAP -> return@readStream false
                    Change.RELOAD -> reload = true
                    Change.PUBLISH -> {
                        attempts = 0
                        cursorExpired = false
                        publish(state, false)
                    }
                    Change.IGNORE -> Unit
                }
                !reload
            }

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
                publish(state, true)
                backoff(++attempts)
                state = try {
                    val previous = state.sequence
                    val reloadNeeded = replay(state.cursor).anyPageNeedsReload(state)
                    val next = if (reloadNeeded) load() else state
                    if (next.sequence > previous) attempts = 0
                    next
                } catch (error: TalosException) {
                    if (!error.cursorExpired) throw error
                    cursorExpired = true
                    load()
                }
            }
            publish(state, false)
        }
    }

    private suspend fun Flow<Replay>.anyPageNeedsReload(state: Projection): Boolean =
        firstOrNull { page ->
            page.events.any { record ->
                when (state.apply(record)) {
                    Change.GAP, Change.RELOAD -> true
                    else -> false
                }
            }
        } != null

    private suspend fun backoff(attempt: Int) {
        if (attempt > 3) fail(NETWORK)
        delay((250L shl (attempt - 1)) + Random.nextLong(150))
    }

    private fun replay(after: String?): Flow<Replay> = flow {
        var cursor = after
        val seen = mutableSetOf<String>()
        if (after != null) seen.add(after)
        do {
            val query = queryParams("sessionId" to sessionId, "afterEventId" to cursor, "replayLimit" to "100")
            val page = http.api.timelineRecover(query).obj("replay").read<Replay>()
            emit(page)
            cursor = page.nextCursor
            if (cursor != null && (cursor.isBlank() || !seen.add(cursor))) fail()
        } while (cursor != null)
    }
}
