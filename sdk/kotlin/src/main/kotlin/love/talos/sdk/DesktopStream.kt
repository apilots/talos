package love.talos.sdk

import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import love.talos.sdk.TalosException.Reason.*
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString

private const val MAX_FRAME_BYTES = 64 * 1024

internal fun OkHttpClient.desktopFrames(
    request: Request,
    admission: JsonObject,
    outgoing: Flow<ByteArray>,
    alternateKind: RouteKind? = null,
    onAlternateFailure: (RouteFailureKind) -> Unit = {},
    admit: (WebSocket, String) -> Boolean,
): Flow<ByteArray> = callbackFlow {
    val ticket = admission.toString()
    if (ticket.encodeToByteArray().size > 8192) fail(INVALID_REQUEST)
    val opened = CompletableDeferred<Unit>()
    val closing = AtomicBoolean()
    val cancelled = AtomicBoolean()
    var receivedMedia = false
    val socket = newWebSocket(request, object : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            try {
                if (admit(webSocket, ticket)) opened.complete(Unit) else close(TalosException(NETWORK))
            } catch (error: TalosRouteException) {
                webSocket.cancel()
                close(error)
                return
            }
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            close(TalosException(INVALID_RESPONSE))
        }

        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            if (bytes.size !in 1..MAX_FRAME_BYTES) {
                close(TalosException(INVALID_RESPONSE))
            } else if (trySend(bytes.toByteArray()).isFailure) {
                // Dropping a chunk would corrupt the RFB byte stream.
                close(TalosException(UNAVAILABLE))
            } else {
                receivedMedia = true
            }
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            closing.set(true)
            webSocket.close(1000, null)
        }

        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
            // Axum sends a close frame without a status, reported as 1005 by OkHttp.
            if (receivedMedia && (code == 1000 || code == 1005)) close() else close(TalosException(UNAVAILABLE))
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            closing.set(true)
            if (cancelled.get() || !isActive) {
                close()
                return
            }
            if (alternateKind != null) {
                val code = response?.let { res ->
                    runCatching {
                        decode<JsonObject>(res.peekBody(65536).string()).obj("error").string("code")
                    }.getOrNull()
                }
                val failure = when {
                    response != null && response.code in 300..399 ->
                        TalosRouteException(RouteFailureKind.REDIRECT_REJECTED, alternateKind, code)
                    response != null && (response.code in listOf(401, 403) ||
                            (response.code == 410 && code != "eventCursorExpired") ||
                            response.code in 502..504 ||
                            code in ALTERNATE_ROUTE_ERROR_CODES) ->
                        mapAlternateHttpStatus(response.code, code, alternateKind)
                    t is TalosRouteException -> t
                    else -> classifyAlternateThrowable(t, alternateKind, dispatched = opened.isCompleted)
                }
                if (failure is TalosRouteException) onAlternateFailure(failure.failureKind)
                close(failure)
                return
            }
            close(TalosException(when (response?.code) {
                401 -> UNAUTHORIZED
                403 -> FORBIDDEN
                else -> NETWORK
            }))
        }
    })
    val writer = launch {
        opened.await()
        outgoing.collect { bytes ->
            if (bytes.isEmpty()) fail(INVALID_REQUEST)
            for (offset in bytes.indices step MAX_FRAME_BYTES) {
                if (closing.get()) return@collect
                val length = minOf(bytes.size - offset, MAX_FRAME_BYTES)
                if (!socket.send(bytes.toByteString(offset, length))) {
                    if (!closing.get()) close(TalosException(NETWORK))
                    return@collect
                }
            }
        }
    }
    awaitClose {
        cancelled.set(true)
        closing.set(true)
        writer.cancel()
        socket.cancel()
    }
}
