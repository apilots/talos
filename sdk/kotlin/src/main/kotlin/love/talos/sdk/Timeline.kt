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

    fun observe(keepListening: Boolean = false): Flow<Snapshot> = http.subscription(observeTimeline(keepListening))

    private fun observeTimeline(keepListening: Boolean): Flow<Snapshot> = flow {
        var state = load()
        emit(state.snapshot())
        var attempts = 0
        var cursorExpired = false
        while (state.running || keepListening) {
            var reload = false
            val after = if (cursorExpired) null else state.cursor
            http.events(sessionId, after)
                .catch { error ->
                    val failure = when (error) {
                        is TalosException -> error
                        is TalosRouteException -> error.toTalosException()
                        else -> throw error
                    }
                    when {
                        failure.cursorExpired && after != null -> {
                            cursorExpired = true
                            reload = true
                        }
                        failure.reason != NETWORK && failure.reason != UNAVAILABLE -> throw error
                    }
                }
                .takeWhile { frame ->
                    when {
                        frame.event == "subscription/terminated" -> return@takeWhile false
                        frame.event.startsWith("timeline/") -> {
                            val change = state.apply(decode<Record>(frame.data))
                            when (change) {
                                Change.GAP -> return@takeWhile false
                                Change.RELOAD -> reload = true
                                Change.PUBLISH -> {
                                    attempts = 0
                                    cursorExpired = false
                                    emit(state.snapshot())
                                }
                                Change.IGNORE -> Unit
                            }
                        }
                        frame.event in setOf("session/activeTurnChanged", "automation/changed", "messageQueue/changed") ->
                            reload = true
                    }
                    !reload
                }.collect()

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
                emit(state.snapshot().copy(reconnecting = true))
                delay((250L shl (attempts - 1)) + Random.nextLong(150))
                state = try {
                    recover(state)
                } catch (error: TalosException) {
                    if (!error.cursorExpired) throw error
                    cursorExpired = true
                    load()
                }
            }
            emit(state.snapshot())
        }
    }.distinctUntilChanged().flowOn(Dispatchers.Default)

    private suspend fun recover(state: Projection): Projection {
        var cursor = state.cursor
        val seen = mutableSetOf<String>()
        do {
            val query = queryParams("sessionId" to sessionId, "afterEventId" to cursor, "replayLimit" to "100")
            val page = http.api.timelineRecover(query).obj("replay").read<Replay>()
            for (record in page.events) {
                when (state.apply(record)) {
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
