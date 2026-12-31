package love.talos.sdk

import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import love.talos.sdk.generated.ConfigGetRequest
import love.talos.sdk.generated.ConfigPath
import love.talos.sdk.generated.ConfigResponse
import love.talos.sdk.generated.ConfigUpdateRequest
import love.talos.sdk.generated.ConfigValue
import love.talos.sdk.generated.SessionMessageSendPolicy
import love.talos.sdk.generated.TypedGateway

enum class FollowUpRoute(internal val policy: SessionMessageSendPolicy) {
    QUEUE(SessionMessageSendPolicy.queue),
    STEER(SessionMessageSendPolicy.steer),
}

data class FollowUpPolicy(val route: FollowUpRoute, val supportsSteering: Boolean)

data class QueuedInput(val id: String, val text: String, val canSteer: Boolean = true)

sealed interface QueueAction {
    data object Recall : QueueAction
    data object Start : QueueAction
    data class Steer(val turnId: String) : QueueAction
    data class Edit(val text: String) : QueueAction
    data class Swap(val neighbor: QueuedInput) : QueueAction
}

enum class WithdrawalOutcome { WITHDRAWN, ALREADY_WITHDRAWN, ALREADY_DELIVERED, TURN_ENDED }

data class Withdrawal(val revision: Long, val outcome: WithdrawalOutcome)

interface QueueGateway {
    suspend fun withdrawInput(sessionId: String, turnId: String, messageId: String, requestId: String): Withdrawal =
        fail(UNAVAILABLE)
    suspend fun queuedInputs(sessionId: String): List<QueuedInput> = fail(UNAVAILABLE)
    suspend fun changeQueuedInput(sessionId: String, input: QueuedInput, action: QueueAction): Unit = fail(UNAVAILABLE)
    suspend fun sessionMessageSendPolicy(): FollowUpRoute = fail(UNAVAILABLE)
    suspend fun setFollowUpPolicy(route: FollowUpRoute, previous: FollowUpRoute? = null): Unit = fail(UNAVAILABLE)
    suspend fun followUpPolicy(provider: String): FollowUpPolicy = fail(UNAVAILABLE)
    suspend fun followUp(
        sessionId: String, turnId: String, requestId: String, text: String, route: FollowUpRoute,
        projectId: String? = null, attachments: List<Attachment> = emptyList(), activation: ModeActivation? = null,
        replay: Boolean = false,
    ): Unit = fail(UNAVAILABLE)
}

private data class Entry(val id: String, val content: JsonArray, val user: QueuedInput?)

private fun JsonObject.entriesInQueue(): List<Entry> {
    val ids = mutableSetOf<String>()
    return (this["messages"] as? JsonArray ?: fail()).map { element ->
        val row = element as? JsonObject ?: fail()
        val id = row.required("id")
        if (!ids.add(id)) fail()
        val content = row.obj("input")["content"] as? JsonArray ?: fail()
        if (content.isEmpty()) fail()
        val source = when (row["source"]) {
            null, JsonNull -> "user"
            else -> row.obj("source").required("type")
        }
        if (source == "loop") return@map Entry(id, content, null)
        if (source != "user") fail()
        var steerable = true
        val text = content.mapNotNull {
            val part = it as? JsonObject ?: fail()
            when (part.required("type")) {
                "text" -> part.string("text") ?: fail()
                "file" -> null
                else -> {
                    steerable = false
                    null
                }
            }
        }.joinToString("\n")
        Entry(id, content, QueuedInput(id, text, steerable))
    }
}

internal class ComputerQueue(private val http: Transport) : QueueGateway {
    private val nodeId get() = http.nodeId ?: fail(INVALID_REQUEST)

    private suspend fun queue(sessionId: String): List<Entry> {
        if (sessionId.isBlank()) fail(INVALID_REQUEST)
        return http.api.messageQueueList(buildJsonObject { put("sessionId", sessionId) }).entriesInQueue()
    }

    override suspend fun queuedInputs(sessionId: String) = queue(sessionId).mapNotNull { it.user }

    override suspend fun changeQueuedInput(sessionId: String, input: QueuedInput, action: QueueAction) {
        val rows = queue(sessionId)
        val users = rows.mapNotNull { it.user }
        val index = users.indexOf(input)
        if (index < 0) fail(INVALID_REQUEST)
        val target = buildJsonObject {
            put("sessionId", sessionId)
            put("messageId", input.id)
        }
        currentCoroutineContext().ensureActive()
        when (action) {
            QueueAction.Recall -> {
                val remaining = http.api.messageQueueDelete(target).entriesInQueue()
                if (remaining.any { it.id == input.id }) fail()
            }
            QueueAction.Start -> {
                val ack = http.api.messageQueueStart(target)
                if (ack.required("sessionId") != sessionId || ack.required("status") !in listOf("accepted", "pending")) fail()
                ack.required("turnId")
            }
            is QueueAction.Steer -> {
                if (!input.canSteer || action.turnId.isBlank()) fail(INVALID_REQUEST)
                val active = activeTurn(sessionId, action.turnId)
                active.requireSteerable()
                val key = "queue:${action.turnId.length}:${action.turnId}:${input.id}"
                steer(sessionId, action.turnId, key, buildJsonObject {
                    put("type", "queuedMessage")
                    put("messageId", input.id)
                })
            }
            is QueueAction.Edit -> {
                val parts = rows.single { it.id == input.id }.content
                val content = buildJsonArray {
                    if (action.text.isNotBlank()) addText(action.text.trim())
                    for (part in parts) if (part.jsonObject.required("type") != "text") add(part)
                }
                if (content.isEmpty()) fail(INVALID_REQUEST)
                val updated = http.api.messageQueueUpdate(buildJsonObject {
                    put("sessionId", sessionId)
                    put("messageId", input.id)
                    putJsonObject("input") { put("content", content) }
                }).entriesInQueue()
                if (updated.none { it.user?.id == input.id && it.user.text == action.text.trim() }) fail()
            }
            is QueueAction.Swap -> {
                val other = users.indexOf(action.neighbor)
                if (other < 0 || kotlin.math.abs(index - other) != 1) fail(INVALID_REQUEST)
                // Keep scheduled occurrences in their original slots.
                val order = rows.map { row ->
                    when (row.user) {
                        input -> action.neighbor.id
                        action.neighbor -> input.id
                        else -> row.id
                    }
                }
                val updated = http.api.messageQueueReorder(buildJsonObject {
                    put("sessionId", sessionId)
                    putJsonArray("messageIds") { order.forEach { add(it) } }
                }).entriesInQueue()
                if (updated.map { it.id } != order) fail()
            }
        }
    }

    override suspend fun followUp(
        sessionId: String, turnId: String, requestId: String, text: String, route: FollowUpRoute,
        projectId: String?, attachments: List<Attachment>, activation: ModeActivation?, replay: Boolean,
    ) {
        if (sessionId.isBlank() || sessionId == "." || sessionId == ".." || turnId.isBlank() || requestId.isBlank() ||
            projectId?.isBlank() == true || attachments.distinctBy { it.id }.size != attachments.size ||
            (activation != null && route != FollowUpRoute.QUEUE) || (replay && route != FollowUpRoute.STEER)
        ) fail(INVALID_REQUEST)
        val content = buildJsonArray {
            if (activation != null) addMode(activation, nodeId) else if (text.isNotBlank()) addText(text)
            addAttachments(attachments)
        }
        if (content.isEmpty()) fail(INVALID_REQUEST)
        val input = buildJsonObject { put("content", content) }
        if (attachments.isNotEmpty()) {
            val files = ComputerAttachments(http, http.userId)
            try {
                for (file in attachments) {
                    if ((file.projectId != null && file.projectId != projectId) ||
                        files.attachment(file.id, projectId) != file) fail(FORBIDDEN)
                }
            } catch (e: TalosException) {
                throw TalosException(e.reason, e.code, attachmentCheckFailed = true)
            }
        }
        // Reconcile an ambiguous submission with its original key even after the turn closes.
        if (!replay) {
            val active = activeTurn(sessionId, turnId)
            if (route == FollowUpRoute.STEER) active.requireSteerable()
        }
        when (route) {
            FollowUpRoute.QUEUE -> http.api.messageQueueAdd(buildJsonObject {
                put("sessionId", sessionId)
                put("input", input)
            }).entriesInQueue()
            FollowUpRoute.STEER -> {
                steer(sessionId, turnId, requestId, buildJsonObject {
                    put("type", "message")
                    put("input", input)
                })
            }
        }
    }

    private suspend fun activeTurn(sessionId: String, turnId: String): JsonObject {
        val current = http.api.sessionActiveTurn(queryParams("sessionId" to sessionId))
        val active = current["activeTurn"] as? JsonObject ?: fail(INVALID_REQUEST)
        if (active.obj("identity").read<Identity>().checked(sessionId) != turnId ||
            (active["messages"] as? JsonArray)?.map { (it as? JsonObject ?: fail()).read<WireMessage>() }?.compacting() == true) fail(INVALID_REQUEST)
        currentCoroutineContext().ensureActive()
        return active
    }

    private fun JsonObject.requireSteerable() {
        if (required("state") != "running" || this["pendingInput"] !in listOf(null, JsonNull) ||
            this["cancellationRequested"] !in listOf(null, JsonNull, JsonPrimitive(false))) fail(INVALID_REQUEST)
    }

    override suspend fun withdrawInput(sessionId: String, turnId: String, messageId: String, requestId: String): Withdrawal {
        if (listOf(sessionId, turnId, messageId, requestId).any { it.isBlank() }) fail(INVALID_REQUEST)
        val ack = http.api.turnWithdrawInput(buildJsonObject {
            put("clientRequestId", requestId)
            putJsonObject("identity") {
                put("sessionId", sessionId)
                put("turnId", turnId)
            }
            put("messageId", messageId)
        })
        if (ack.obj("identity").read<Identity>().checked(sessionId) != turnId || ack.required("messageId") != messageId) fail()
        val revision = ack.number("revision")?.takeIf { it >= 0 } ?: fail()
        return Withdrawal(revision, when (ack.required("outcome")) {
            "withdrawn" -> WithdrawalOutcome.WITHDRAWN
            "alreadyWithdrawn" -> WithdrawalOutcome.ALREADY_WITHDRAWN
            "alreadyDelivered" -> WithdrawalOutcome.ALREADY_DELIVERED
            "turnEnded" -> WithdrawalOutcome.TURN_ENDED
            else -> fail()
        })
    }

    private suspend fun steer(sessionId: String, turnId: String, requestId: String, input: JsonObject) {
        val ack = http.api.turnInput(buildJsonObject {
            put("clientRequestId", requestId)
            putJsonObject("identity") {
                put("sessionId", sessionId)
                put("turnId", turnId)
            }
            put("input", input)
        })
        if (ack.obj("identity").read<Identity>().checked(sessionId) != turnId ||
            ack.required("requestId") != requestId) fail()
        val id = ack.required("messageId")
        if (input.string("type") == "queuedMessage" && id != input.required("messageId")) fail()
    }

    private val typed = TypedGateway(http.api)

    private suspend fun readPolicy() =
        typed.configGet(ConfigGetRequest(path = ConfigPath.sessionMessageSendPolicy)).policy()

    override suspend fun sessionMessageSendPolicy(): FollowUpRoute {
        // Only the account directory can establish ownership of the selected computer.
        if (!nodeId.validComponent()) fail(INVALID_REQUEST)
        val computer = http.api.computerRead(queryParams("nodeId" to nodeId))
        if (computer.required("nodeId") != nodeId || computer.string("ownerUserId") != http.userId) fail(FORBIDDEN)
        if (computer["available"] != JsonPrimitive(true) || computer.required("status") != "enabled") fail(UNAVAILABLE)
        return readPolicy()
    }

    override suspend fun setFollowUpPolicy(route: FollowUpRoute, previous: FollowUpRoute?) {
        val current = sessionMessageSendPolicy()
        if (previous != null && current != previous) fail(INVALID_REQUEST)
        if (current == route) return
        val value = ConfigValue.SessionMessageSendPolicyVariant(route.policy)
        val response = typed.configUpdate(ConfigUpdateRequest(value = value))
        if (response.policy() != route || sessionMessageSendPolicy() != route) fail()
    }

    override suspend fun followUpPolicy(provider: String): FollowUpPolicy {
        if (provider.isBlank()) fail(INVALID_REQUEST)
        val requested = readPolicy()
        val supported = try {
            val catalog = http.api.modelList(queryParams("nodeId" to nodeId, "providerKind" to provider))
            when (catalog["agentCapabilities"]) {
                null, JsonNull -> provider == "kernel"
                else -> when (catalog.obj("agentCapabilities")["dynamicInput"]) {
                    JsonPrimitive(true) -> true
                    JsonPrimitive(false) -> false
                    else -> fail()
                }
            }
        } catch (error: TalosException) {
            // The queue route doesn't require a model catalog.
            if (requested == FollowUpRoute.STEER || error.reason == UNAUTHORIZED) throw error
            false
        }
        return FollowUpPolicy(if (supported) requested else FollowUpRoute.QUEUE, supported)
    }
}

private fun ConfigResponse.policy(): FollowUpRoute {
    val value = (this as? ConfigResponse.SessionMessageSendPolicyVariant)?.policy ?: fail()
    return FollowUpRoute.entries.firstOrNull { it.policy == value } ?: fail()
}

private fun JsonArrayBuilder.addText(text: String) = addJsonObject {
    put("type", "text")
    put("text", text)
}
