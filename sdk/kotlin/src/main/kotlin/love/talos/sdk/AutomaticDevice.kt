package love.talos.sdk

import java.security.KeyFactory
import java.security.KeyPair
import java.security.MessageDigest
import java.security.Signature
import java.security.spec.X509EncodedKeySpec
import java.util.Base64

/** Persist a single identity per account and origin, including across logout. */
fun interface DeviceKeyStore {
    fun loadOrCreate(alias: String): DeviceSigningKey
}

/** Supply native Ed25519 primitives. The SDK owns transcripts and authorization. */
interface DeviceSigningKey {
    val publicKey: ByteArray
    fun sign(message: ByteArray): ByteArray
    fun verify(key: ByteArray, message: ByteArray, signature: ByteArray): Boolean

    companion object {
        fun fromKeyPair(keys: KeyPair): DeviceSigningKey = JcaDeviceKey(keys)
    }
}

private class JcaDeviceKey(private val keys: KeyPair) : DeviceSigningKey {
    // SubjectPublicKeyInfo prefix for Ed25519 (RFC 8410).
    private val prefix = byteArrayOf(0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0)
    override val publicKey = keys.public.encoded.let {
        require(it.size == prefix.size + 32 && it.copyOf(prefix.size).contentEquals(prefix))
        it.copyOfRange(prefix.size, it.size)
    }

    override fun sign(message: ByteArray): ByteArray = Signature.getInstance("Ed25519").run {
        initSign(keys.private)
        update(message)
        sign()
    }

    override fun verify(key: ByteArray, message: ByteArray, signature: ByteArray): Boolean =
        Signature.getInstance("Ed25519").run {
            initVerify(KeyFactory.getInstance("Ed25519").generatePublic(X509EncodedKeySpec(prefix + key)))
            update(message)
            verify(signature)
        }
}

internal fun deviceAlias(origin: String, userId: String): String {
    val digest = MessageDigest.getInstance("SHA-256").digest("$origin\u0000$userId".encodeToByteArray())
    return "talos.routes.v1." + Base64.getUrlEncoder().withoutPadding().encodeToString(digest)
}
