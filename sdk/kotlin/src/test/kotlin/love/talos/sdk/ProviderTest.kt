package love.talos.sdk

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.TalosException.Reason.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.*

class ProviderTest {
    private val server = MockWebServer()
    private val gateway = ComputerProviders(Transport(server.url("/")).scoped(Credential("u", "Alex", "token"), "mac"))
    private val catalog = """{"models":[{"id":"m","provider":"engine","name":"Model","input":["image"],
        "selection_capabilities":{"reasoning":"effort","reasoning_efforts":["medium","high"],
        "default_reasoning_effort":"medium"},"reasoning_reset":"required"}],
        "defaultModelSelection":{"modelRef":{"provider":"engine","id":"m"},"agentOptions":{}},
        "defaultPermissionMode":"askForApproval","permissionModes":["askForApproval","approveForMe","fullAccess"]}"""
    private val session = """{"session":{"id":"s","userId":"u","nodeId":"mac","title":"Demo",
        "providerKind":"codex","sessionKind":"standard","effectiveMode":null,
        "modelSelection":{"modelRef":{"provider":"engine","id":"m"},"agentOptions":{},"reasoningEffort":"medium"}}}"""

    @AfterTest
    fun close() = server.shutdown()

    private fun respond(vararg responses: String) {
        for (data in responses) server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
    }

    @Test
    fun externalProviderLoginRequiresAVerifiedAccount() = runBlocking {
        val unauthorized = { server.enqueue(MockResponse().setResponseCode(401)) }
        unauthorized()
        respond("""{"user":{"user_id":"u","username":"Alex","disabled":false}}""")
        unauthorized()
        val provider = assertFailsWith<TalosException> { gateway.providerCatalog("codex") }
        assertEquals("providerAuthenticationRequired", provider.code)
        unauthorized()
        unauthorized()
        assertEquals(UNAUTHORIZED, assertFailsWith<TalosException> { gateway.providerCatalog("codex") }.reason)
    }

    @Test
    fun initialOptionsRoundTripAndCannotBeUsedOnAContinuation() = runBlocking {
        respond("""{"data":[{"providerKind":"kernel","available":false},{"providerKind":"codex","available":true}]}""", catalog)
        assertEquals(listOf("codex"), gateway.providers())
        assertEquals("/v1/computers/mac/agent-providers", server.takeRequest().path)
        val model = gateway.providerCatalog("codex").models.single()
        assertEquals("/v1/models?nodeId=mac&providerKind=codex", server.takeRequest().path)
        respond(catalog, session, catalog)
        assertEquals(model, gateway.providerCatalog("codex", refresh = true).models.single())
        assertEquals("/v1/models?nodeId=mac&providerKind=codex&refresh=true", server.takeRequest().path)
        gateway.providerSettings("s", "codex", refresh = true)
        assertEquals("/v1/sessions/s", server.takeRequest().path)
        assertEquals("/v1/models?nodeId=mac&providerKind=codex&refresh=true", server.takeRequest().path)
        val options = ProviderOptions("codex", model, "high", "askForApproval")
        assertEquals(options, decodeProviderOptions(encodeProviderOptions(options)))
        val body = buildJsonObject { putProviderOptions(true, options, listOf(Attachment("f", mimeType = "image/png"))) }
        assertEquals("codex", body.required("providerKind"))
        assertEquals("high", body.obj("modelSelection").required("reasoningEffort"))
        assertTrue(body.obj("modelSelection").obj("agentOptions").isEmpty())
        assertEquals("askForApproval", body.required("userPermissionMode"))
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            buildJsonObject { putProviderOptions(false, options, emptyList()) }
        }.reason)
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            buildJsonObject { putProviderOptions(true, options, listOf(Attachment("f"))) }
        }.reason)
    }

    @Test
    fun confirmAccessCheckOwnershipAndRejectChangesDuringExecution() = runBlocking {
        respond(session, catalog)
        val expected = gateway.providerSettings("s", "codex")
        for (change in listOf(ProviderChange.Permission("fullAccess"), ProviderChange.Permission(null),
            ProviderChange.Permission("approveForMe"), ProviderChange.Model(expected.selected, null))) {
            assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
                gateway.updateProviderSettings(expected, change)
            }.reason)
        }
        assertEquals(2, server.requestCount)
        val update = ProviderChange.Permission("fullAccess")
        respond(session, catalog, """{"activeTurn":{}}""")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.updateProviderSettings(expected, update, confirmed = true)
        }.reason)
        respond(session.replace("\"mac\"", "\"other\""))
        assertEquals(FORBIDDEN, assertFailsWith<TalosException> {
            gateway.updateProviderSettings(expected, update, confirmed = true)
        }.reason)
        assertEquals(6, server.requestCount)
    }

    @Test
    fun sessionPatchTargetsOneSettingAndRechecksCurrentCatalog() = runBlocking {
        respond(session, catalog, session, catalog.replace("medium", "low"))
        val expected = gateway.providerSettings("s", "codex")
        val change = ProviderChange.Model(expected.selected, "high")
        assertEquals(INVALID_REQUEST, assertFailsWith<TalosException> {
            gateway.updateProviderSettings(expected, change)
        }.reason)
        respond(session, catalog, """{"activeTurn":null}""", session.replace("medium", "high"))
        assertEquals("high", gateway.updateProviderSettings(expected, change).effort)
        repeat(7) { assertEquals("GET", server.takeRequest().method) }
        val patch = server.takeRequest()
        assertEquals("PATCH", patch.method)
        assertEquals("/v1/sessions/s", patch.path)
        val body = decode<JsonObject>(patch.body.readUtf8())
        assertEquals(JsonNull, body["currentDirectory"])
        assertEquals(JsonNull, body.obj("conf")["userPermissionMode"])
        assertEquals("high", body.obj("conf").obj("modelSelection").required("reasoningEffort"))
    }
}
