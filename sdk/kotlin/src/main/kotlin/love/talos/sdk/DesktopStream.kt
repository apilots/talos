package love.talos.sdk

import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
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
    admit: (WebSocket, String) -> Boolean,
): Flow<ByteArray> = callbackFlow {
    val ticket = admission.toString()
    if (ticket.encodeToByteArray().size > 8192) fail(INVALID_REQUEST)
    val opened = CompletableDeferred<Unit>()
    val closing = AtomicBoolean()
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
        writer.cancel()
        socket.cancel()
    }
}
