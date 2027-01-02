package love.talos.storage

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import love.talos.sdk.*
import org.json.JSONArray
import org.json.JSONObject

data class Draft(val text: String = "", val requestId: String? = null, val sessionId: String? = null,
            val acceptedTurn: String? = null, val files: List<Attachment> = emptyList(),
            val mode: Mode? = null, val activation: ModeActivation? = null,
            val route: FollowUpRoute? = null, val activeTurn: String? = null,
            val options: ProviderOptions? = null, val gitPlacement: GitPlacement? = null)

interface Vault {
    suspend fun credential(): Credential?
    suspend fun save(credential: Credential)
    suspend fun read(user: String, computer: String, session: String?): Draft
    suspend fun write(user: String, computer: String, session: String?, draft: Draft)
    suspend fun removeSession(user: String, computer: String, rootKey: String, sidePrefix: String)
    suspend fun clear()
}

internal class SealedValues(context: Context, name: String, private val alias: String) {
    private val prefs = context.getSharedPreferences(name, Context.MODE_PRIVATE)
    private val keys by lazy { KeyStore.getInstance("AndroidKeyStore").apply { load(null) } }

    private fun key(): SecretKey = (keys.getKey(alias, null) as? SecretKey) ?: run {
        val spec = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build()
        KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
            .apply { init(spec) }.generateKey()
    }

    fun put(name: String, value: JSONObject?) {
        val edit = prefs.edit()
        if (value == null) edit.remove(name)
        else {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key())
            cipher.updateAAD(name.toByteArray())
            val data = cipher.iv + cipher.doFinal(value.toString().toByteArray())
            edit.putString(name, Base64.encodeToString(data, Base64.NO_WRAP))
        }
        check(edit.commit())
    }

    fun get(name: String): JSONObject? {
        val data = Base64.decode(prefs.getString(name, null) ?: return null, Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, data, 0, 12))
        cipher.updateAAD(name.toByteArray())
        return JSONObject(String(cipher.doFinal(data, 12, data.size - 12), Charsets.UTF_8))
    }

    fun removeMatching(matches: (String) -> Boolean) {
        val edit = prefs.edit()
        prefs.all.keys.filter(matches).forEach { edit.remove(it) }
        check(edit.commit())
    }

    fun clear() {
        val cleared = prefs.edit().clear().commit()
        keys.deleteEntry(alias)
        check(cleared)
    }
}

/** A fixed Connections origin. Bind each value to the account, computer and route it was saved for. */
class DeviceVault(context: Context) : Vault {
    private val values = SealedValues(context, "private_v1", "talos.device.v1")
    private val io = Dispatchers.IO.limitedParallelism(1)

    override suspend fun credential() = withContext(io) {
        values.get("account")?.let { Credential(it.getString("id"), it.getString("username"), it.getString("token")) }
    }

    override suspend fun save(credential: Credential) = withContext(io) {
        values.put("account", JSONObject().put("id", credential.userId)
            .put("username", credential.username).put("token", credential.token))
    }

    private fun route(user: String, computer: String, session: String?) =
        JSONArray(listOf(user, computer, session)).toString()

    override suspend fun read(user: String, computer: String, session: String?) = withContext(io) {
        values.get(route(user, computer, session))?.let {
            Draft(it.getString("text"), it.optString("request").ifEmpty { null },
                it.optString("session").ifEmpty { null }, it.optString("turn").ifEmpty { null },
                decodeAttachments(it.optString("files").ifEmpty { null }),
                it.optString("mode").takeIf(String::isNotEmpty)?.let(Mode::valueOf),
                it.optString("activation").takeIf(String::isNotEmpty)?.let(::decodeMode),
                it.optString("route").takeIf(String::isNotEmpty)?.let(FollowUpRoute::valueOf),
                it.optString("activeTurn").ifEmpty { null },
                decodeProviderOptions(it.optString("options")),
                it.optString("git").takeIf(String::isNotBlank)?.let(::decodeGit))
        } ?: Draft()
    }

    override suspend fun write(user: String, computer: String, session: String?, draft: Draft) = withContext(io) {
        val data = if (draft.text.isEmpty() && draft.requestId == null && draft.files.isEmpty() && draft.mode == null &&
            draft.options == null && draft.gitPlacement == null) null
            else JSONObject().put("text", draft.text).put("request", draft.requestId)
                .put("session", draft.sessionId).put("turn", draft.acceptedTurn)
                .put("files", encodeAttachments(draft.files)).put("mode", draft.mode?.name)
                .put("activation", draft.activation?.let(::encodeMode))
                .put("route", draft.route?.name).put("activeTurn", draft.activeTurn)
                .put("options", encodeProviderOptions(draft.options)).put("git", draft.gitPlacement?.let(::encodeGit))
        values.put(route(user, computer, session), data)
    }

    override suspend fun removeSession(user: String, computer: String, rootKey: String, sidePrefix: String) = withContext(io) {
        val root = route(user, computer, rootKey)
        values.removeMatching { key ->
            if (!key.startsWith("[")) return@removeMatching false
            val path = JSONArray(key)
            key == root || (path.optString(0) == user && path.optString(1) == computer &&
                path.optString(2).startsWith(sidePrefix))
        }
    }

    override suspend fun clear() = withContext(io) { values.clear() }
}
