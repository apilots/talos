package love.talos.sdk

import kotlinx.serialization.json.*
import love.talos.sdk.generated.GatewayOperation.*
import love.talos.sdk.TalosException.Reason.INVALID_REQUEST
import love.talos.sdk.generated.GatewayHttpBindings
import love.talos.sdk.generated.GatewayHttpMode
import love.talos.sdk.generated.GatewayHttpScope
import love.talos.sdk.generated.GatewayOperation

internal fun Map<String, String?>.asParams() = JsonObject(mapValues { JsonPrimitive(it.value) })

internal fun queryParams(vararg fields: Pair<String, String?>) = mapOf(*fields).asParams()

internal fun sessionParams(id: String, passive: Boolean = false): JsonObject {
    if (!id.validComponent()) fail(INVALID_REQUEST)
    return buildJsonObject {
        put("sessionId", id)
        if (passive) put("passive", true)
    }
}

private val PATH_PARAM_PATTERN = Regex("\\{([^}]+)\\}")

internal class GatewayHttpExecutor(
    private val http: Transport,
) : GatewayHttpBindings {
    override suspend fun call(
        wire: String,
        params: JsonObject?,
        idempotencyKey: String?,
    ): JsonObject {
        val operation = GatewayOperation.fromWire(wire)
            ?: throw TalosException(INVALID_REQUEST, "unknownOperation")
        return call(operation, params, idempotencyKey)
    }

    override suspend fun call(
        operation: GatewayOperation,
        params: JsonObject?,
        idempotencyKey: String?,
    ): JsonObject {
        val route = operation.route
        if (route.nullParams && params != null && params.isNotEmpty()) {
            fail(INVALID_REQUEST)
        }
        val input = params ?: JsonObject(emptyMap())
        val payload = when (operation) {
            CONFIG_GET -> if ("path" in input) input else JsonObject(input + ("path" to JsonPrimitive("llm")))
            FILE_PREVIEW_PREPARE -> {
                val source = input.obj("source")
                if (source.string("kind") == "file") buildJsonObject {
                    input.forEach { (key, value) -> put(key, value) }
                    put("source", scopedObject(source, GatewayHttpScope.COMPUTER))
                } else input
            }
            else -> input
        }
        // Check before stripping path parameters, including directory paths with no body.
        val target = when (operation) {
            AUTH_LOGIN_START, AUTH_LOGIN_STATUS, AUTH_LOGIN_CANCEL -> http.anonymous()
            COMPUTER_LOCAL -> if (http.routes != null) http else http.account()
            else -> if (route.scope == GatewayHttpScope.ROOT) http.account() else http
        }
        target.validateTarget(payload)
        if (operation == AUTH_LOGOUT) target.cancelSubscriptions()
        val pathKeys = linkedSetOf<String>()
        val resolvedPath = PATH_PARAM_PATTERN.replace(route.path.removePrefix("/")) { match ->
            val expr = match.groupValues[1]
            val parts = expr.split('.')
            pathKeys.add(parts.first())
            val raw = resolvePathValue(payload, parts, route.scope)
            if (raw.isBlank() || raw == "." || raw == "..") fail(INVALID_REQUEST)
            http.segment(raw)
        }

        if (http.routes != null) {
            val read = when (operation) {
                SESSION_HISTORY -> RouteOperation.SESSION_HISTORY_READ
                SESSION_ACTIVE_TURN -> RouteOperation.SESSION_ACTIVE_TURN_READ
                SESSION_GET -> RouteOperation.SESSION_DETAIL_READ
                MESSAGE_QUEUE_LIST -> RouteOperation.SESSION_QUEUE_READ
                else -> null
            }
            if (read != null) {
                val sessionId = payload.required("sessionId")
                if (!sessionId.validComponent()) fail(INVALID_REQUEST)
                val query = if (route.mode == GatewayHttpMode.QUERY_REST) {
                    encodeQuery(scopedObject(stripKeys(payload, pathKeys), route.scope))
                } else emptyMap()
                val path = if (operation == MESSAGE_QUEUE_LIST) {
                    SESSION_GET.route.path.removePrefix("/").replace("{sessionId}", http.segment(sessionId)) + "/message-queue"
                } else resolvedPath
                return http.routes.executePilotJson(read, sessionId, path, query)
            }
        }
        val verb = route.verb.name
        val key = when (operation) {
            TURN_START -> payload.string("clientRequestId") ?: idempotencyKey ?: java.util.UUID.randomUUID().toString()
            TURN_RETRY -> "retry_${payload.required("clientMessageId")}_${payload.required("retryOfMessageId")}"
            else -> idempotencyKey
        }
        if (idempotencyKey != null && key != idempotencyKey) fail(INVALID_REQUEST)
        if (operation == FILE_LIST) {
            val fields = payload.filterKeys { it != "tags" && (it != "scope" || payload["scope"] is JsonPrimitive) }.toMutableMap()
            (payload["scope"] as? JsonObject)?.let {
                fields["scope"] = JsonPrimitive(it.required("type"))
                it["projectId"]?.let { id -> fields["projectId"] = id }
            }
            val tags = (payload["tags"] as? JsonArray)?.map {
                (it as? JsonPrimitive)?.takeIf { t -> t.isString }?.content ?: fail(INVALID_REQUEST)
            }.orEmpty()
            return target.get(resolvedPath, encodeQuery(JsonObject(fields)), tags)
        }
        return when (route.mode) {
            GatewayHttpMode.MULTIPART -> {
                val bytes = try {
                    java.util.Base64.getDecoder().decode(payload.string("dataBase64") ?: fail(INVALID_REQUEST))
                } catch (_: IllegalArgumentException) {
                    fail(INVALID_REQUEST)
                }
                target.upload(payload.obj("request"), bytes, resolvedPath)
            }
            GatewayHttpMode.DISPATCH -> target.dispatch(route.wire, scopedObject(payload, route.scope), key)
            GatewayHttpMode.CUSTOM -> when (operation) {
                AGENT_READ -> target.get(resolvedPath, mapOf("nodeId" to
                    (payload.obj("agentRef").string("nodeId") ?: http.nodeId)))
                SESSION_ACTIVITY -> target.post(resolvedPath, payload.obj("action"), key)
                TIMELINE_RECOVER -> {
                    val query = mapOf(
                        "after_event_id" to payload.string("afterEventId"),
                        "limit" to (payload["replayLimit"] as? JsonPrimitive)?.contentOrNull,
                    )
                    http.routes?.executePilotJson(
                        RouteOperation.SESSION_TIMELINE_RECOVERY_READ, payload.required("sessionId"), resolvedPath, query,
                    ) ?: target.get(resolvedPath, query)
                }
                CONFIG_UPDATE -> target.put(resolvedPath, mapOf("nodeId" to http.nodeId), payload.obj("value"))
                WORKSPACE_DOC_WRITE -> target.put(resolvedPath,
                    mapOf("nodeId" to http.nodeId, "agentId" to payload.string("agentId")), buildJsonObject {
                        put("content", payload.string("content") ?: fail(INVALID_REQUEST))
                        putJsonObject("base_version") {
                            when (payload["expected_version"]) {
                                null, JsonNull -> put("mode", "must_not_exist")
                                else -> {
                                    put("mode", "match")
                                    put("version_token", payload.required("expected_version"))
                                }
                            }
                        }
                    })
                else -> fail(INVALID_REQUEST)
            }
            GatewayHttpMode.NONE -> target.execute(
                method = verb,
                path = resolvedPath,
                key = key,
            )
            GatewayHttpMode.QUERY, GatewayHttpMode.QUERY_REST -> {
                val entries = scopedObject(
                    source = if (route.mode == GatewayHttpMode.QUERY_REST) stripKeys(payload, pathKeys) else payload,
                    scope = route.scope,
                )
                target.execute(
                    method = verb,
                    path = resolvedPath,
                    query = encodeQuery(entries),
                    key = key,
                )
            }
            GatewayHttpMode.JSON, GatewayHttpMode.JSON_REST -> {
                val body = scopedObject(
                    source = if (route.mode == GatewayHttpMode.JSON_REST) stripKeys(payload, pathKeys) else payload,
                    scope = route.scope,
                )
                target.execute(
                    method = verb,
                    path = resolvedPath,
                    body = if (operation == TURN_START) JsonObject(body + ("clientRequestId" to JsonPrimitive(key))) else body,
                    key = key,
                )
            }
        }
    }

    private fun resolvePathValue(
        payload: JsonObject,
        parts: List<String>,
        scope: GatewayHttpScope,
    ): String {
        var current: JsonElement? = payload
        for (part in parts) {
            current = (current as? JsonObject)?.get(part)
        }
        if (parts.size == 1 && parts[0] == "nodeId" && scope == GatewayHttpScope.COMPUTER) {
            val boundNodeId = http.nodeId
            if (current == null || current is JsonNull) {
                return boundNodeId ?: fail(INVALID_REQUEST)
            }
            val value = (current as? JsonPrimitive)?.content ?: fail(INVALID_REQUEST)
            if (boundNodeId != null && value != boundNodeId) fail(INVALID_REQUEST)
            return value
        }
        if (current == null || current is JsonNull) fail(INVALID_REQUEST)
        return (current as? JsonPrimitive)?.content ?: fail(INVALID_REQUEST)
    }

    private fun stripKeys(payload: JsonObject, keys: Set<String>): JsonObject {
        if (keys.isEmpty()) return payload
        return JsonObject(payload.filterKeys { it !in keys })
    }

    private fun scopedObject(source: JsonObject, scope: GatewayHttpScope): JsonObject {
        val boundNodeId = http.nodeId
        if (scope != GatewayHttpScope.COMPUTER || boundNodeId == null) return source
        val existing = source["nodeId"]
        if (existing != null && existing !is JsonNull) {
            val value = (existing as? JsonPrimitive)?.takeIf { it.isString }?.content ?: fail(INVALID_REQUEST)
            if (value != boundNodeId) fail(INVALID_REQUEST)
            return source
        }
        val merged = LinkedHashMap<String, JsonElement>(source.size + 1)
        merged.putAll(source)
        merged["nodeId"] = JsonPrimitive(boundNodeId)
        return JsonObject(merged)
    }

    private fun encodeQuery(entries: JsonObject): Map<String, String?> {
        if (entries.isEmpty()) return emptyMap()
        val query = LinkedHashMap<String, String?>(entries.size)
        for ((key, value) in entries) {
            when (value) {
                is JsonNull -> Unit
                is JsonPrimitive -> query[key] = value.content
                is JsonArray -> {
                    if (value.isEmpty()) continue
                    query[key] = value.joinToString(",") { item ->
                        (item as? JsonPrimitive)?.takeIf { it.isString && ',' !in it.content }?.content
                            ?: fail(INVALID_REQUEST)
                    }
                }
                is JsonObject -> fail(INVALID_REQUEST)
            }
        }
        return query
    }
}
