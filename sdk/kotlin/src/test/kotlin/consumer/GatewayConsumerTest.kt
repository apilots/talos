package consumer

import java.util.Base64
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import love.talos.sdk.Credential
import love.talos.sdk.TalosClient
import love.talos.sdk.generated.*
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

class GatewayConsumerTest {
    @Test
    fun loopbackOriginSupportsDiscoveryAndComputerTransfers() = runBlocking {
        MockWebServer().use { server ->
            val client = TalosClient.forOrigin(server.url("/").toString())
            server.enqueue(MockResponse().setBody("""{"status":"healthy"}"""))
            assertEquals(JsonPrimitive("healthy"), client.health()["status"])
            val health = server.takeRequest()
            assertEquals("/health", health.path)
            assertNull(health.getHeader("Authorization"))

            val gateway = client.forComputer(Credential("user", "Name", "token"), "computer-a")
            fun success(data: String) {
                server.enqueue(MockResponse().setBody("""{"status":"success","data":$data}"""))
            }
            fun request(method: String, path: String) = server.takeRequest().apply {
                assertEquals(method, this.method)
                assertEquals(path, this.path)
                assertEquals("computer-a", getHeader("x-talos-computer"))
                assertEquals("Bearer token", getHeader("Authorization"))
            }

            val config = buildJsonObject { put("model", "demo") }
            val response = """{"type":"llm","config":$config}"""
            success(response)
            assertEquals(config, gateway.llmConfigRead()["config"])
            request("GET", "/v1/llm?nodeId=computer-a")
            success(response)
            assertEquals(config, gateway.llmConfigWrite(config)["config"])
            assertEquals(config.toString(), request("PUT", "/v1/llm?nodeId=computer-a").body.readUtf8())

            success("""{"doc":{"kind":"identity","path":"identity","content":"task","exists":true,"version_token":"v2"}}""")
            val saved = gateway.typed.workspaceDocWrite(
                WorkspaceDocWriteRequest(content = "task", expected_version = "v1", kind = WorkspaceDocKind.identity)
            )
            assertEquals("v2", saved.doc.version_token)
            val write = request("PUT", "/v1/workspace/docs/identity?nodeId=computer-a")
            assertEquals(Json.parseToJsonElement("""{"mode":"match","version_token":"v1"}"""),
                Json.parseToJsonElement(write.body.readUtf8()).jsonObject["base_version"])

            success("""{"file":{"fileId":"id","scope":{"type":"personal"},"originalFilename":"file",
                "sizeBytes":3,"mimeType":"text/plain","tags":[],"metadata":{},"createdAt":1,"updatedAt":2},
                "dataBase64":"YWJj"}""")
            val content = gateway.typed.fileContent(FileReadRequest("id"))
            assertEquals("abc", Base64.getDecoder().decode(content.dataBase64).decodeToString())
            request("GET", "/v1/files/id/content")

            fun assertEmptyUpload(path: String) {
                val form = request("POST", path).body.readUtf8()
                val filePart = form.substringAfter("Content-Type: application/octet-stream")
                assertTrue(filePart.startsWith("\r\nContent-Length: 0\r\n\r\n\r\n--"))
            }
            success("""{"file":{"fileId":"empty","scope":{"type":"personal"},"originalFilename":"empty.txt",
                "sizeBytes":0,"mimeType":"text/plain","tags":[],"metadata":{},"createdAt":1,"updatedAt":2}}""")
            val file = FileUploadRequest("empty.txt", emptyMap(), FileScope.Personal, emptyList())
            assertEquals(0L, gateway.typed.fileUpload(FileUploadParams("", file)).file.sizeBytes)
            assertEmptyUpload("/v1/files")

            success("""{"artifactId":"artifact","clientRequestId":"request","fileId":"empty",
                "revision":1,"sessionId":"session","status":"published"}""")
            val artifact = ArtifactPublishRequest("request", filename = "empty.txt", target = ArtifactTarget.Talos("session"))
            val published = gateway.typed.artifactPublish(ArtifactPublishParams("", artifact))
            assertEquals("empty", published.fileId)
            assertEmptyUpload("/v1/artifacts")
        }
    }
}
