package love.talos.storage

import android.content.Context
import android.util.Base64
import com.google.crypto.tink.subtle.Ed25519Sign
import com.google.crypto.tink.subtle.Ed25519Verify
import java.security.GeneralSecurityException
import love.talos.sdk.DeviceKeyStore
import love.talos.sdk.DeviceSigningKey
import org.json.JSONObject

/** Tink supports Ed25519 on API 26+. Android KeyStore seals the seed separately from logout data. */
class SigningKeys(context: Context) : DeviceKeyStore {
    private val values = SealedValues(context, "connection_keys_v1", "talos.connection.keys.v1")

    override fun loadOrCreate(alias: String): DeviceSigningKey = synchronized(SigningKeys::class.java) {
        val saved = values.get(alias)
        val seed = if (saved == null) Ed25519Sign.KeyPair.newKeyPair().privateKey
            else Base64.decode(saved.getString("seed"), Base64.NO_WRAP)
        val signer: Ed25519Sign
        val raw: ByteArray
        try {
            // Tink's KeyPair retains the supplied array. Finish deriving both
            // components before clearing the temporary seed.
            signer = Ed25519Sign(seed)
            raw = Ed25519Sign.KeyPair.newKeyPairFromSeed(seed).publicKey
            if (saved == null) {
                values.put(alias, JSONObject().put("seed", Base64.encodeToString(seed, Base64.NO_WRAP)))
            }
        } finally {
            seed.fill(0)
        }
        object : DeviceSigningKey {
            override val publicKey = raw
            override fun sign(message: ByteArray): ByteArray = signer.sign(message)
            override fun verify(key: ByteArray, message: ByteArray, signature: ByteArray): Boolean =
                try {
                    Ed25519Verify(key).verify(signature, message)
                    true
                } catch (_: GeneralSecurityException) {
                    false
                }
        }
    }
}
