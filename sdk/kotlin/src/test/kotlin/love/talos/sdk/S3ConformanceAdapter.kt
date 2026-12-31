package love.talos.sdk

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import love.talos.sdk.generated.FilePreviewPrepareRequest
import love.talos.sdk.generated.FilePreviewReadRequest
import love.talos.sdk.generated.FilePreviewCloseRequest
import love.talos.sdk.generated.FilePreviewSource
import java.io.File
import java.util.Base64
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.system.exitProcess

internal object S3ConformanceAdapter {
    private val json = Json { ignoreUnknownKeys = true }

    fun run(
        origin: String,
        scenario: String,
        inputJson: String,
        timeoutMs: Long,
    ): Pair<Int, JsonObject> = runBlocking {
        val input = json.parseToJsonElement(inputJson).jsonObject
        val targetComputer = input.required("targetComputer")
        val sessionId = input.required("sessionId")
        val token = input.required("bearerToken")
        val credential = Credential(userId = "s3-actor", username = "S3 Actor", token = token)
        val client: TalosClient = TalosClient.forOrigin(origin)
        val gateway by lazy { client.forComputer(credential, targetComputer) }

        try {
            withTimeout(timeoutMs) {
                when (scenario) {
                    "positive-operations" -> {
                        runPositiveOperations(origin, gateway)
                        0 to buildJsonObject { put("status", "ok") }
                    }
                    "account-directory" -> {
                        val cases = input.obj("casePayloads")
                        val attempt = client.startLogin(cases.obj("auth/login/start").read())
                        if (client.pollLogin(attempt.loginId) !is LoginResult.Pending) fail()
                        client.cancelLogin(attempt.loginId)
                        runAccountDirectory(gateway, cases)
                    }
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
                    "project-turn-admission" -> {
                        val ack = gateway.turnStart(input.obj("casePayloads").obj("project-first-turn"))
                            .turnAdmission(sessionId)
                        if (ack.status != AdmissionStatus.ACCEPTED) fail()
                        0 to buildJsonObject {
                            put("status", "ok")
                            put("turnId", ack.turnId)
                        }
                    }
                    "write-uncertain-reconcile" -> runWriteUncertainReconcile(gateway, sessionId, input)
                    "preview-cancel-and-range" -> runPreviewCancelAndRange(gateway, input)
                    "supported-relay-discovery" -> {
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
            1 to errorOutput(code)
        }
    }

    private suspend fun runPositiveOperations(origin: String, gateway: GatewayClient) {
        val source = File(requireNotNull(System.getenv("TALOS_S3_CASES")))
        val destination = File(requireNotNull(System.getenv("TALOS_S3_RESULTS")))
        val cases = json.parseToJsonElement(source.readText()).jsonObject
        val results = cases.toSortedMap().mapValues { (method, params) ->
            when (method) {
                "auth/mcpOauthCallback" -> JsonPrimitive(TalosClient.mcpOauthCallbackUrl(
                    origin, params.jsonObject.required("state"), code = params.jsonObject.required("code")
                ))
                "transfer/llmConfigRead" -> gateway.llmConfigRead()
                "transfer/llmConfigWrite" -> gateway.llmConfigWrite(params.jsonObject)
                "stream/desktop" -> {
                    val frame = gateway.desktopStream(params.jsonObject, emptyFlow()).first()
                    buildJsonArray { frame.forEach { add(JsonPrimitive(it.toInt() and 255)) } }
                }
                else -> positiveRpc(method, params, gateway.typed)
            }
        }
        destination.writeText(JsonObject(results).toString())
    }

    private suspend fun runAccountDirectory(gateway: GatewayClient, cases: JsonObject): Pair<Int, JsonObject> {
        gateway.userCurrent(cases.obj("user/current"))
        gateway.computerLocal()
        gateway.computerList(cases.obj("computer/list"))
        gateway.computerCreate(cases.obj("computer/create"))
        val computer = gateway.computerRead(cases.obj("computer/read"))
        gateway.computerRename(cases.obj("computer/rename"))
        gateway.computerSetStatus(cases.obj("computer/setStatus"))
        gateway.computerRotateCredential(cases.obj("computer/rotateCredential"))
        gateway.computerDelete(cases.obj("computer/delete"))
        return 0 to buildJsonObject {
            put("status", "ok")
            put("directoryNodeId", computer.required("nodeId"))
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
        var writeUncertain = false
        try {
            gateway.turnStart(input.obj("casePayloads").obj("project-first-turn"))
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
        val turnId = activeResponse.obj("activeTurn").obj("identity").required("turnId")

        return if (writeUncertain) {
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
    ): Pair<Int, JsonObject> {
        val api = gateway.typed
        val descriptor = api.filePreviewPrepare(FilePreviewPrepareRequest(
            FilePreviewSource.File(input.string("fileId") ?: "demo-file")
        ))
        val id = descriptor.previewId
        val path = descriptor.entryPath
        val bytes = gateway.filePreviewResource(id, path, 0L..15L)
        val first = api.filePreviewRead(FilePreviewReadRequest(16, 0, id, path))
        if (first.offset != 0L || !bytes.contentEquals(Base64.getDecoder().decode(first.dataBase64))) fail()
        kotlinx.coroutines.coroutineScope {
            val job = launch { api.filePreviewRead(FilePreviewReadRequest(22, 16, id, path)) }
            val signal = java.io.File(requireNotNull(System.getenv("TALOS_S3_READ_STARTED")))
            withTimeout(2_000L) {
                while (job.isActive && !signal.isFile) delay(5)
            }
            if (!job.isActive) fail()
            job.cancelAndJoin()
        }
        val closed = api.filePreviewClose(FilePreviewCloseRequest(id)).closed
        return 0 to buildJsonObject {
            put("status", "ok")
            put("previewClosed", closed)
            put("previewRangeBytes", bytes.size)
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
