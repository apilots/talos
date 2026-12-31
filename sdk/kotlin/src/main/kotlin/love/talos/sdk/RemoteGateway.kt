package love.talos.sdk

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.transform
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.INVALID_REQUEST

/** One SSE record, preserving the full timeline or change notification payload. */
data class SessionEvent(val event: String, val data: JsonObject)

interface RemoteGateway {
    suspend fun turnRetry(sessionId: String, clientMessageId: String, retryOfMessageId: String,
                          input: JsonObject): Admission

    suspend fun configGet(path: String): JsonObject
    suspend fun configUpdate(value: JsonObject): JsonObject
    suspend fun configDelete(path: String): Boolean

    fun sessionEvents(sessionId: String, afterEventId: String? = null, turnId: String? = null,
                      closeWhenIdle: Boolean? = null, closeOnTerminal: Boolean? = null,
                      limit: Int? = null): Flow<SessionEvent>

    /** Each collection obtains a fresh grant. Cancel the collector to close both directions. */
    fun desktopStream(request: JsonObject, outgoing: Flow<ByteArray>): Flow<ByteArray>
}

internal fun JsonObject.turnAdmission(sessionId: String, messageId: String? = null): Admission {
    if (required("sessionId") != sessionId) fail()
    val status = when (required("status")) {
        "pending" -> AdmissionStatus.PENDING
        "accepted" -> AdmissionStatus.ACCEPTED
        "failed" -> AdmissionStatus.FAILED
        "failedNoFirstEvent" -> AdmissionStatus.FAILED_NO_FIRST_EVENT
        else -> fail()
    }
    return Admission(required("turnId"), status, messageId)
}

internal class ComputerRemote(private val http: Transport) : RemoteGateway {
    private val nodeId get() = http.nodeId ?: fail(INVALID_REQUEST)

    override suspend fun turnRetry(sessionId: String, clientMessageId: String, retryOfMessageId: String,
                                   input: JsonObject): Admission {
        if (!sessionId.validComponent() || clientMessageId.isBlank() || retryOfMessageId.isBlank() ||
            (input["content"] as? JsonArray).isNullOrEmpty()) fail(INVALID_REQUEST)
        val body = buildJsonObject {
            put("sessionId", sessionId)
            put("input", input)
            put("clientMessageId", clientMessageId)
            put("retryOfMessageId", retryOfMessageId)
        }
        val ack = http.post("v1/turns/retry", body, "retry_${clientMessageId}_$retryOfMessageId")
        return ack.turnAdmission(sessionId, ack.string("messageId"))
    }

    override suspend fun configGet(path: String): JsonObject {
        if (!path.validComponent()) fail(INVALID_REQUEST)
        return http.get("v1/config/${http.segment(path)}", mapOf("nodeId" to nodeId))
            .also { if (it.required("type") != path) fail() }
    }

    override suspend fun configUpdate(value: JsonObject): JsonObject {
        val type = value.string("type")?.takeIf { it.isNotBlank() } ?: fail(INVALID_REQUEST)
        return http.put("v1/config", mapOf("nodeId" to nodeId), value)
            .also { if (it.required("type") != type) fail() }
    }

    override suspend fun configDelete(path: String): Boolean {
        if (path.isBlank()) fail(INVALID_REQUEST)
        return http.post("v1/app/request", buildJsonObject {
            put("method", "config/delete")
            putJsonObject("params") {
                put("nodeId", nodeId)
                put("path", path)
            }
        }).read<ConfigDeleteResponse>().success
    }

    override fun sessionEvents(sessionId: String, afterEventId: String?, turnId: String?, closeWhenIdle: Boolean?,
                               closeOnTerminal: Boolean?, limit: Int?): Flow<SessionEvent> {
        if (!sessionId.validComponent() || afterEventId?.isBlank() == true || turnId?.isBlank() == true ||
            (limit != null && limit <= 0)) fail(INVALID_REQUEST)
        return http.events("v1/sessions/${http.segment(sessionId)}/events", afterEventId, turnId,
            closeWhenIdle, closeOnTerminal, limit).transform { frame ->
            val data = decode<JsonObject>(frame.data)
            if (frame.event == "subscription/terminated") {
                if ("sessionId" in data && data.required("sessionId") != sessionId) fail()
                val reason = data.required("reason")
                if (reason != "completed") throw TalosException(TalosException.Reason.UNAVAILABLE, reason)
                return@transform
            }
            if (frame.event.startsWith("timeline/")) {
                val identity = data.obj("event").obj("data").obj("identity").read<Identity>()
                val actual = identity.checked(sessionId)
                if (turnId != null && actual != turnId) fail()
            } else if (data.required("sessionId") != sessionId) fail()
            emit(SessionEvent(frame.event, data))
        }
    }

    override fun desktopStream(request: JsonObject, outgoing: Flow<ByteArray>) = flow {
        http.requireDesktopOrigin()
        val grant = GatewayHttpExecutor(http).desktopOpen(request)
        for (key in listOf("viewerId", "generation", "inputMode")) {
            if (grant.required(key) != request.string(key)) fail()
        }
        for (key in listOf("controllerId", "inputEpoch")) {
            if ((grant[key] ?: JsonNull) != (request[key] ?: JsonNull)) fail()
        }
        // The server enforces the deadline. A mobile clock may differ from the Gateway's.
        (grant["expiresAt"] as? JsonPrimitive)?.takeUnless { it.isString }?.longOrNull ?: fail()
        emitAll(http.desktop(grant, outgoing))
    }
}

@kotlinx.serialization.Serializable
private class ConfigDeleteResponse(val success: Boolean)
