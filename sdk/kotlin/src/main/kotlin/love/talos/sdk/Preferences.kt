package love.talos.sdk

import kotlinx.serialization.Serializable
import love.talos.sdk.TalosException.Reason.*
import java.time.DateTimeException
import java.time.LocalDate

data class WorkspaceIdentity(val path: String, val content: String?)

data class UsageDay(val date: LocalDate, val tokens: Long?)
data class ModelUsage(val provider: String, val name: String, val tokens: Long?)

class UsageBucket(days: List<UsageDay>) {
    val start = days.first().date
    val end = days.last().date
    val partial = days.any { it.tokens == null }
    val tokens = days.mapNotNull { it.tokens }.takeIf { it.isNotEmpty() }?.sum()
}

class ProfileUsage internal constructor(
    val days: List<UsageDay>,
    val models: List<ModelUsage>,
    val cacheReads: Long?,
) {
    fun buckets(weekly: Boolean) = if (weekly) days.chunked(7).map(::UsageBucket)
        else days.takeLast(7).map { UsageBucket(listOf(it)) }

    fun total(weekly: Boolean) = UsageBucket(if (weekly) days else days.takeLast(7))

    fun shares(): List<Float>? {
        val total = models.sumOf { it.tokens?.toDouble() ?: return null }
        if (total <= 0) return null
        return models.map { (checkNotNull(it.tokens) / total).toFloat() }
    }
}

interface PreferencesGateway {
    val serviceHost: String get() = ""
    val preferencesNodeId: String? get() = null
    suspend fun checkConnections(): Unit = fail(UNAVAILABLE)
    suspend fun preferencesComputers(): List<Computer> = fail(UNAVAILABLE)
    suspend fun preferencesFor(computer: Computer): Gateway = fail(UNAVAILABLE)
    suspend fun profileUsage(): ProfileUsage = fail(UNAVAILABLE)
    suspend fun workspaceIdentity(): WorkspaceIdentity = fail(UNAVAILABLE)
}

@Serializable
private class WorkspaceDoc(val kind: String, val path: String, val exists: Boolean, val content: String? = null)

@Serializable
private class Profile(
    val asOfDate: String,
    val dailyUsage: List<Day>,
    val modelUsage: List<Model>,
    val usage: Usage?,
    val usageAvailable: Boolean,
) {
    @Serializable class Day(val date: String, val usageAvailable: Boolean, val usage: Usage)
    @Serializable class Model(val modelRef: Ref, val usageAvailable: Boolean, val usage: Usage)
    @Serializable class Ref(val provider: String, val id: String)
    @Serializable class Usage(val total_tokens: Long, val cache_read_input_tokens: Long? = null)

    private fun Long.checked() = takeIf { it in 0..4294967295L } ?: fail()

    fun visible(): ProfileUsage {
        try {
            // Dates belong to the host calendar. The phone's timezone must not shift them.
            val end = LocalDate.parse(asOfDate)
            val daily = dailyUsage.associateBy { LocalDate.parse(it.date) }
            if (daily.size != dailyUsage.size) fail()
            val days = List(28) { offset ->
                val date = end.minusDays(27L - offset)
                val day = daily[date]?.takeIf { it.usageAvailable }
                UsageDay(date, day?.usage?.total_tokens?.checked())
            }
            val models = modelUsage.map {
                ModelUsage(it.modelRef.provider, it.modelRef.id, it.usage.total_tokens.checked().takeIf { _ -> it.usageAvailable })
            }
            return ProfileUsage(days, models, if (usageAvailable) usage?.cache_read_input_tokens?.checked() else null)
        } catch (_: DateTimeException) {
            fail()
        }
    }
}

internal class ComputerPreferences(private val http: Transport) : PreferencesGateway {
    override val serviceHost get() = http.host
    override val preferencesNodeId get() = http.nodeId
    private val query get() = mapOf("nodeId" to (http.nodeId ?: fail(INVALID_REQUEST)))

    override suspend fun checkConnections() = http.checkConnections()

    override suspend fun preferencesComputers() = http.availableComputers()

    override suspend fun preferencesFor(computer: Computer): Gateway {
        val current = preferencesComputers().singleOrNull { it.nodeId == computer.nodeId } ?: fail(FORBIDDEN)
        if (!current.available) fail(UNAVAILABLE)
        return ComputerGateway(http.forComputer(current.nodeId), http.userId, current.nodeId)
    }

    override suspend fun profileUsage() = http.get("v1/profile", query).read<Profile>().visible()

    override suspend fun workspaceIdentity(): WorkspaceIdentity {
        val doc = http.get("v1/workspace/docs/identity", query).obj("doc").read<WorkspaceDoc>()
        if (doc.kind != "identity" || doc.path.isBlank()) fail()
        return WorkspaceIdentity(doc.path, if (doc.exists) doc.content ?: fail() else null)
    }
}
