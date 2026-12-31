package love.talos.sdk

import kotlinx.serialization.json.*
import okhttp3.Request
import okio.HashingSink
import okio.blackholeSink
import okio.buffer
import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.security.KeyFactory
import java.security.KeyPair
import java.security.MessageDigest
import java.security.Signature
import java.security.spec.X509EncodedKeySpec
import java.util.Base64
import java.util.UUID

private fun ByteArray.url64() = Base64.getUrlEncoder().withoutPadding().encodeToString(this)
private fun ByteArray.sha256() = MessageDigest.getInstance("SHA-256").digest(this)
private fun ByteArray.keyId() = "ed25519:" + sha256().copyOf(16).url64()

internal fun Request.computerBinding(ticket: String? = null): String {
    val hash = HashingSink.sha256(blackholeSink())
    hash.buffer().use { sink ->
        fun field(value: String) {
            val bytes = value.encodeToByteArray()
            sink.writeLong(bytes.size.toLong()).write(bytes)
        }
        field(method.uppercase())
        field(url.encodedPath + (url.encodedQuery?.let { "?$it" } ?: ""))
        if (ticket != null) field(ticket) else {
            val length = body?.contentLength() ?: 0L
            require(length >= 0)
            sink.writeLong(length)
            body?.writeTo(sink)
        }
        field(body?.contentType()?.toString()?.trim().orEmpty())
        field(header("Range")?.trim().orEmpty())
    }
    return "v2:" + hash.hash.toByteArray().url64()
}

/** A raw Ed25519 verification key, pinned independently of route discovery. */
class RouteHostPin private constructor(
    val computerId: String,
    val verificationKey: String,
    private val origin: String?,
    private val allocation: Regex?,
) {
    constructor(computerId: String, origin: String, verificationKey: String) :
        this(computerId, verificationKey, origin, null)

    internal fun matches(candidate: String, kind: RouteKind): Boolean =
        candidate == origin || (kind == RouteKind.TUNNEL && allocation?.matches(candidate) == true)

    companion object {
        fun tunnelZone(computerId: String, zone: String, verificationKey: String): RouteHostPin {
            require(zone.length <= 217 && ':' !in zone)
            validateHttpsOrigin("https://$zone", RouteKind.TUNNEL)
            return RouteHostPin(computerId, verificationKey, null, Regex("https://tl-[0-9a-f]{32}[.]" + Regex.escape(zone)))
        }
    }
}

fun interface NativeDeviceSigner {
    suspend fun signNative(computerId: String, deviceKeyId: String, binding: String): String
}

/** Requires an Ed25519 JCA provider. The private key stays in the caller's key store. */
class RouteDevice(
    private val keys: KeyPair,
    approvedDeviceKeyId: String,
    hosts: List<RouteHostPin>,
) : DeviceProofSigner, RequestDeviceProofSigner, NativeDeviceSigner, HostProofVerifier {
    private val pins = hosts.toList()
    private val publicBytes = keys.public.encoded.let {
        require(it.size == prefix.size + 32 && it.copyOf(prefix.size).contentEquals(prefix))
        it.copyOfRange(prefix.size, it.size)
    }
    val deviceKeyId = publicBytes.keyId()

    init {
        require(deviceKeyId == approvedDeviceKeyId)
        val probe = UUID.randomUUID().toString().encodeToByteArray()
        require(verify(publicBytes, probe, signature(probe)))
    }

    fun config(lanAccessChecker: LanAccessChecker? = null) = ComputerRoutesConfig(
        deviceKeyId, this, this, this,
        lanDirectEnabled = lanAccessChecker != null,
        lanAccessChecker = lanAccessChecker ?: LanAccessChecker { _, _ -> LanAccessDecision.PLATFORM_VERIFICATION_UNAVAILABLE },
        nativeDeviceSigner = this,
        trustedOrigin = { computer, origin, key, kind -> pin(computer, origin, key, kind) != null },
    )

    private fun pin(computer: String, origin: String, key: String, kind: RouteKind) = pins.asSequence()
        .filter { it.computerId == computer && it.matches(origin, kind) }
        .map { Base64.getUrlDecoder().decode(it.verificationKey) }
        .firstOrNull { it.size == 32 && it.keyId() == key }

    private fun signature(bytes: ByteArray) = Signature.getInstance("Ed25519").run {
        initSign(keys.private)
        update(bytes)
        sign()
    }

    private fun verify(raw: ByteArray, bytes: ByteArray, signature: ByteArray) =
        Signature.getInstance("Ed25519").run {
            initVerify(KeyFactory.getInstance("Ed25519").generatePublic(X509EncodedKeySpec(prefix + raw)))
            update(bytes)
            verify(signature)
        }

    override suspend fun verify(
        challenge: RouteSessionChallengeResponse, expectedOrigin: String, expectedHostKeyRef: String, expectedRouteKind: RouteKind,
    ): Boolean = with(challenge) {
        val host = pin(computerId, expectedOrigin, expectedHostKeyRef, expectedRouteKind) ?: return false
        val transcript = Transcript("host-challenge").apply {
            text(challengeId, clientNonce, expectedOrigin, computerId, hostIncarnation, routeId, expectedRouteKind.name.lowercase())
            writeLong(bindingRevision)
            text(hostKeyRef)
            writeLong(expiresAt)
        }
        runCatching {
            val proof = Base64.getUrlDecoder().decode(hostProof)
            proof.size == 64 && proof.url64() == hostProof && hostKeyRef == expectedHostKeyRef &&
                verify(host, transcript.bytes(), proof)
        }.getOrDefault(false)
    }

    override suspend fun signNative(computerId: String, deviceKeyId: String, binding: String): String {
        require(this.deviceKeyId == deviceKeyId)
        val time = RouteClock.SYSTEM.nowEpochSecs()
        val nonce = UUID.randomUUID().toString()
        val message = "talos-native-v2\n$computerId\n$deviceKeyId\n$time\n$nonce\n$binding"
        return "v2.${publicBytes.url64()}.$time.$nonce.${signature(message.encodeToByteArray()).url64()}"
    }

    override suspend fun sign(context: SessionCreateProofContext): String = with(context) {
        proof("device-session-create", context.deviceKeyId) {
            put("challengeId", challengeId)
            put("clientNonce", clientNonce)
            put("computerId", computerId)
            put("hostIncarnation", hostIncarnation)
            put("routeId", routeId)
            put("routeKind", routeKind.name.lowercase())
            put("origin", origin)
            put("bindingRevision", bindingRevision)
            put("deviceKeyId", context.deviceKeyId)
            put("grantSha256", grantToken.encodeToByteArray().sha256().url64())
            put("targetSessionId", targetSessionId)
            put("requestedOperations", wire.encodeToJsonElement(requestedOperations))
        }
    }

    override suspend fun signRequest(context: RequestProofContext): String = with(context) {
        proof("device-request", context.deviceKeyId) {
            put("routeSessionId", routeSessionId)
            put("deviceKeyId", context.deviceKeyId)
            put("computerId", computerId)
            put("routeId", routeId)
            put("routeKind", routeKind.name.lowercase())
            put("origin", origin)
            put("requestPath", requestPath)
            put("operation", wire.encodeToJsonElement(operation))
            put("targetSessionId", targetSessionId)
        }
    }

    private fun proof(domain: String, id: String, fields: JsonObjectBuilder.() -> Unit): String {
        require(id == deviceKeyId)
        val now = RouteClock.SYSTEM.nowEpochSecs()
        val payload = buildJsonObject {
            fields()
            put("issuedAt", now)
            put("expiresAt", now + 30)
            put("nonce", UUID.randomUUID().toString())
        }
        // Preserve declaration order when projecting the wire fields onto the Host transcript.
        val transcript = Transcript(domain).apply {
            writeInt(1)
            for (value in payload.values) when (value) {
                is JsonArray -> {
                    writeInt(value.size)
                    value.forEach { text(it.jsonPrimitive.content) }
                }
                is JsonPrimitive -> if (value.isString) text(value.content) else writeLong(value.long)
                else -> error("Unsupported proof field")
            }
        }
        return buildJsonObject {
            put("version", 1)
            payload.forEach { (name, value) -> put(name, value) }
            put("signature", signature(transcript.bytes()).url64())
        }.toString().encodeToByteArray().also { require(it.size <= 3072) }.url64()
    }

    private class Transcript(domain: String, private val data: ByteArrayOutputStream = ByteArrayOutputStream()) :
        DataOutputStream(data) {
        init { write("talos.route.$domain.v1\u0000".encodeToByteArray()) }
        fun text(vararg fields: String) {
            for (field in fields) {
                val bytes = field.encodeToByteArray()
                writeInt(bytes.size)
                write(bytes)
            }
        }
        fun bytes() = data.toByteArray()
    }

    private companion object {
        // SubjectPublicKeyInfo prefix for Ed25519 (RFC 8410).
        val prefix = byteArrayOf(0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0)
    }
}
