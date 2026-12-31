package love.talos.sdk

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import love.talos.sdk.TalosException.Reason.INVALID_REQUEST
import love.talos.sdk.generated.GatewayHttpBindings
import love.talos.sdk.generated.GatewayHttpMode
import love.talos.sdk.generated.GatewayHttpScope
import love.talos.sdk.generated.GatewayOperation

private val PATH_PARAM_PATTERN = Regex("\\{([^}]+)}")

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
        val payload = params ?: JsonObject(emptyMap())
        // Check before stripping path parameters, including directory paths with no body.
        http.nodeId?.let { owner ->
            val targets = listOf(
                payload["nodeId"], payload["computerId"],
                (payload["agentRef"] as? JsonObject)?.get("nodeId"),
                (payload["source"] as? JsonObject)?.get("nodeId"),
            )
            if (targets.any { it != null && it !is JsonNull && it != JsonPrimitive(owner) }) {
                fail(INVALID_REQUEST)
            }
        }
        val pathKeys = linkedSetOf<String>()
        val resolvedPath = PATH_PARAM_PATTERN.replace(route.path.removePrefix("/")) { match ->
            val expr = match.groupValues[1]
            val parts = expr.split('.')
            pathKeys.add(parts.first())
            val raw = resolvePathValue(payload, parts, route.scope)
            if (raw.isBlank() || raw == "." || raw == "..") fail(INVALID_REQUEST)
            http.segment(raw)
        }

        val verb = route.verb.name
        return when (route.mode) {
            GatewayHttpMode.NONE -> http.execute(
                method = verb,
                path = resolvedPath,
                key = idempotencyKey,
            )
            GatewayHttpMode.QUERY, GatewayHttpMode.QUERY_REST -> {
                val entries = scopedObject(
                    source = if (route.mode == GatewayHttpMode.QUERY_REST) stripKeys(payload, pathKeys) else payload,
                    scope = route.scope,
                )
                http.execute(
                    method = verb,
                    path = resolvedPath,
                    query = encodeQuery(entries),
                    key = idempotencyKey,
                )
            }
            GatewayHttpMode.JSON, GatewayHttpMode.JSON_REST -> {
                val body = scopedObject(
                    source = if (route.mode == GatewayHttpMode.JSON_REST) stripKeys(payload, pathKeys) else payload,
                    scope = route.scope,
                )
                http.execute(
                    method = verb,
                    path = resolvedPath,
                    body = body,
                    key = idempotencyKey,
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
