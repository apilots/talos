package love.talos.sdk

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import okhttp3.HttpUrl.Companion.toHttpUrl
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.system.exitProcess

internal object S3ConformanceAdapter {
    private val json = Json { ignoreUnknownKeys = true }

    fun run(
        origin: String,
        scenario: String,
        inputJson: String,
        timeoutMs: Long,
        awaitPreviewRead: suspend () -> Unit = {
            val signal = java.io.File(requireNotNull(System.getenv("TALOS_S3_READ_STARTED")))
            while (!signal.isFile) delay(5)
        },
    ): Pair<Int, JsonObject> = runBlocking {
        val input = json.parseToJsonElement(inputJson).jsonObject
        val targetComputer = input.required("targetComputer")
        val sessionId = input.required("sessionId")
        val token = input.required("bearerToken")
        val credential = Credential(userId = "s3-actor", username = "S3 Actor", token = token)
        val client: TalosClient = Connections(origin.toHttpUrl())
        val gateway: GatewayClient = client.forComputer(credential, targetComputer)

        try {
            withTimeout(timeoutMs) {
                when (scenario) {
                    "target-isolation-and-logout" -> runTargetIsolationAndLogout(client, gateway, credential, sessionId)
                    "history-and-timeline-resume" -> runHistoryAndTimelineResume(gateway, sessionId)
                    "retry-admission" -> {
                        val retry = input.obj("casePayloads").obj("retry-user-message")
                        val ack = gateway.turnRetry(sessionId, retry.required("clientMessageId"),
                            retry.required("retryOfMessageId"), retry.obj("input"))
                        if (ack.status != AdmissionStatus.ACCEPTED) fail()
                        0 to buildJsonObject {
                            put("status", "ok")
                            put("admittedTurnId", ack.turnId)
                        }
                    }
                    "write-uncertain-reconcile" -> runWriteUncertainReconcile(gateway, sessionId, input)
                    "preview-cancel-and-range" -> runPreviewCancelAndRange(gateway, input, awaitPreviewRead)
                    "supported-relay-discovery", "unsupported-method-or-version" -> {
                        client.checkService()
                        0 to buildJsonObject { put("status", "ok") }
                    }
                    else -> 1 to errorOutput("unknown_scenario")
                }
            }
        } catch (_: TimeoutCancellationException) {
            1 to errorOutput("timeout")
        } catch (e: TalosException) {
            val code = e.code ?: e.reason.name
            val exitCode = if (scenario == "unsupported-method-or-version") 0 else 1
            exitCode to errorOutput(code)
        }
    }

    private suspend fun runTargetIsolationAndLogout(
        client: TalosClient,
        gateway: GatewayClient,
        credential: Credential,
        sessionId: String,
    ): Pair<Int, JsonObject> {
        val loggedOut = AtomicBoolean(false)
        val sawLateEmission = AtomicBoolean(false)
        val sawSseEvent = AtomicBoolean(false)

        val ok = kotlinx.coroutines.coroutineScope {
            val job = launch(start = CoroutineStart.UNDISPATCHED) {
                try {
                    gateway.observePrimary(sessionId).collect { snapshot ->
                        if (loggedOut.get()) {
                            sawLateEmission.set(true)
                        } else if ((snapshot.lastEventSeq ?: 0L) > 0L) {
                            sawSseEvent.set(true)
                        }
                    }
                } catch (_: CancellationException) {
                    // Expected cancellation on logout.
                }
            }

            // Wait for an actual SSE-backed emission (not the initial load() snapshot at seq 0).
            val deadline = System.currentTimeMillis() + 2000L
            while (!sawSseEvent.get() && System.currentTimeMillis() < deadline) {
                delay(15)
            }
            if (!sawSseEvent.get()) {
                job.cancelAndJoin()
                return@coroutineScope false
            }

            loggedOut.set(true)
            job.cancel()
            client.logout(credential)
            job.join()
            // Wait past the server's post-logout late-frame window.
            delay(100)
            !sawLateEmission.get()
        }

        return 0 to buildJsonObject {
            put("status", if (ok) "ok" else "error")
            if (!ok) put("errorCode", "late_reply_or_missing_sse")
            put("lateReplyDiscarded", ok)
        }
    }

    private suspend fun runHistoryAndTimelineResume(
        gateway: GatewayClient,
        sessionId: String,
    ): Pair<Int, JsonObject> {
        val observedIds = mutableListOf<String>()
        withTimeout(5000L) {
            kotlinx.coroutines.coroutineScope {
                val job = launch {
                    gateway.observe(sessionId).collect { snapshot ->
                        val eventId = snapshot.lastEventId
                        if (!snapshot.reconnecting && eventId != null) {
                            observedIds.add(eventId)
                            if (observedIds.size >= 3) cancel()
                        }
                    }
                }
                job.join()
            }
        }
        return 0 to buildJsonObject {
            put("status", if (observedIds.isNotEmpty()) "ok" else "error")
            if (observedIds.isEmpty()) put("errorCode", "no_timeline_events_observed")
            put("receivedEventIds", buildJsonArray {
                for (id in observedIds) add(JsonPrimitive(id))
            })
        }
    }

    private suspend fun runWriteUncertainReconcile(
        gateway: GatewayClient,
        sessionId: String,
        input: JsonObject,
    ): Pair<Int, JsonObject> {
        val casePayload = (input["casePayloads"] as? JsonObject)?.get("project-first-turn") as? JsonObject
        val requestId = casePayload?.string("clientRequestId") ?: "s3-client-req-1"
        val text = "s3 write reconciliation check"

        var writeUncertain = false
        try {
            gateway.send(
                sessionId = sessionId,
                requestId = requestId,
                text = text,
                newSession = true,
            )
        } catch (e: TalosException) {
            if (e.reason == TalosException.Reason.NETWORK || e.reason == TalosException.Reason.UNAVAILABLE) {
                writeUncertain = true
            } else {
                throw e
            }
        }

        // Reconcile via real GatewayClient active-turn read without retrying POST /v1/turns/start.
        val activeResponse = gateway.sessionActiveTurn(buildJsonObject {
            put("sessionId", sessionId)
        })
        val activeTurn = activeResponse["activeTurn"] as? JsonObject
        val turnId = activeTurn?.string("turnId")
            ?: (activeTurn?.get("identity") as? JsonObject)?.string("turnId")

        return if (writeUncertain && !turnId.isNullOrBlank()) {
            0 to buildJsonObject {
                put("status", "ok")
                put("writeUncertain", true)
                put("reconciledTurnId", turnId)
            }
        } else {
            1 to buildJsonObject {
                put("status", "error")
                put("errorCode", "reconciliation_failed")
                put("writeUncertain", writeUncertain)
            }
        }
    }

    private suspend fun runPreviewCancelAndRange(
        gateway: GatewayClient,
        input: JsonObject,
        awaitPreviewRead: suspend () -> Unit,
    ): Pair<Int, JsonObject> {
        val fileId = input.string("fileId") ?: "demo-file"
        var cancelledInFlight = false
        kotlinx.coroutines.coroutineScope {
            val job = launch {
                gateway.loadAttachment(Attachment(fileId))
            }
            awaitPreviewRead()
            if (job.isActive) {
                cancelledInFlight = true
                job.cancelAndJoin()
            }
        }
        return 0 to buildJsonObject {
            put("status", if (cancelledInFlight) "ok" else "error")
            if (!cancelledInFlight) put("errorCode", "preview_not_cancelled_in_flight")
            put("previewClosed", cancelledInFlight)
        }
    }

    private fun errorOutput(code: String): JsonObject = buildJsonObject {
        put("status", "error")
        put("errorCode", code)
    }
}

fun main() {
    val origin = System.getenv("TALOS_S3_ORIGIN") ?: error("Missing TALOS_S3_ORIGIN")
    val scenario = System.getenv("TALOS_S3_SCENARIO") ?: error("Missing TALOS_S3_SCENARIO")
    val input = System.getenv("TALOS_S3_INPUT") ?: "{}"
    val timeoutMs = System.getenv("TALOS_S3_TIMEOUT_MS")?.toLongOrNull() ?: 5000L

    val (exitCode, output) = S3ConformanceAdapter.run(origin, scenario, input, timeoutMs)
    println(output.toString())
    exitProcess(exitCode)
}
