import Foundation
import TalosModels
import TalosSDK
import Testing

private final class WorkspaceProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    override func startLoading() {
        guard let url = request.url, request.value(forHTTPHeaderField: "x-talos-computer") == "mac",
              let payload = response(for: url) else {
            client?.urlProtocol(self, didFailWithError: URLError(.badURL))
            return
        }
        let body = #"{"status":"success","data":\#(payload)}"#
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    private func response(for url: URL) -> String? {
        let plugin = #"""
        {"id":"p","kind":"mcp_server","warnings":[],"documents":[],"metadata":{"name":"Search","description":"Find files"},
         "definition":{"kind":"mcp_server","plugin":{"manifest_path":"mcp.json",
         "server":{"name":"search","transport":{"type":"stdio","command":"ignored","env":{"KEY":"hidden"}}}}},
         "status":{"status":"installed","enabled":true,"install_id":"install","installed_path":"ignored"}}
        """#
        let skill = #"""
        {"name":"Lint","description":"Style checks","enabled":true,"path":"/review/SKILL.md",
         "read_only":true,"root":"/review","scope":"external"}
        """#
        if request.httpMethod == "POST" {
            guard let stream = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream else { return nil }
            stream.open()
            defer { stream.close() }
            guard let body = try? JSONSerialization.jsonObject(with: stream) as? [String: Any],
                  body["nodeId"] as? String == "mac" else { return nil }
            switch url.path {
            case "/v1/plugin/list" where body["include_disabled"] as? Bool == true:
                return #"{"plugins":[\#(plugin)],"warnings":[]}"#
            case "/v1/plugin/read" where body["plugin_id"] as? String == "p":
                return #"{"plugin":\#(plugin),"documents":[]}"#
            case "/v1/plugin/disable" where body["install_id"] as? String == "install":
                let changed = plugin.replacingOccurrences(of: "true", with: "false")
                return #"{"plugin":\#(changed)}"#
            case "/v1/skills/read" where (body["selector"] as? [String: String])?["path"] == "/review/SKILL.md":
                return #"{"document":{"summary":\#(skill),"contents":"Run the formatter."}}"#
            default: return nil
            }
        }
        guard let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              query.contains(.init(name: "nodeId", value: "mac")) else { return nil }
        let fields = #"""
        "memoryId":"one","title":"Focus","kind":"task","importance":"high","occurredAt":123,
        "source":{"date":"2026-07-16"}
        """#
        switch url.path {
        case "/v1/skills/suggest" where query.contains(.init(name: "query", value: "Li"))
            && query.contains(.init(name: "limit", value: "8")):
            return #"{"data":[\#(skill)]}"#
        case "/v1/skills" where query.contains(.init(name: "include_disabled", value: "false")):
            let pluginSkill = skill.replacingOccurrences(of: "external", with: "plugin")
            let disabled = pluginSkill.replacingOccurrences(of: "true", with: "false")
            return #"{"data":[\#(skill),\#(disabled),\#(pluginSkill)]}"#
        case "/v1/skills":
            return #"{"data":[\#(skill)]}"#
        case "/v1/memory/entries" where query.contains(.init(name: "kinds", value: "task,decision")):
            return #"{"data":[]}"#
        case "/v1/memory/entries" where query.contains(.init(name: "kinds", value: "task"))
            && query.contains(.init(name: "sinceAt", value: "100"))
            && query.contains(.init(name: "untilAt", value: "200"))
            && query.contains(.init(name: "query", value: "focus")):
            return #"{"data":[{\#(fields),"rank":1,"preview":"Summary"}],"nextCursor":"next"}"#
        case "/v1/memory/entries/one":
            return #"{"memory":{\#(fields),"body":"Full text"}}"#
        default: return nil
        }
    }
}

struct WorkspaceTests {
    private func gateway(node: String = "mac", user: String = "user") -> GatewayClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [WorkspaceProtocol.self]
        let http = HTTPClient(origin: URL(string: "https://workspace.invalid")!, configuration: config)
        return GatewayClient(http: http, token: "fixture", userID: user, nodeID: node)
    }

    @Test func memorySearchAndDetailAreScopedToTheOriginalAccountAndComputer() async throws {
        let client = gateway()
        let filter = MemoryFilter(query: " focus ", kind: .task, sinceAt: 100, untilAt: 200)
        let page = try await client.memories(filter)
        let entry = try #require(page.entries.first)
        #expect(page.nextCursor == "next")
        #expect(entry.text == "Summary")
        #expect(try await client.memory(entry).text == "Full text")
        await #expect(throws: ServiceError.forbidden) { try await gateway(user: "other").memory(entry) }
        await #expect(throws: ServiceError.forbidden) { try await gateway(node: "other").memory(entry) }
        await #expect(throws: ServiceError.invalidResponse) { try await client.memories(filter, cursor: "next") }
        let multi = try await client.api.memoryEntryList(.init(kinds: .value([.task, .decision])))
        #expect(multi.data.isEmpty)
    }

    @Test func mcpUsesSafeMetadataAndWriteRequiresAConfirmedReadback() async throws {
        let client = gateway()
        let rows = try await client.plugins()
        let row = try #require(rows.first)
        #expect(row.canToggle)
        #expect(row.kind == .mcp)
        #expect(try await client.plugin(row).detail == "MCP · stdio")
        await #expect(throws: ServiceError.forbidden) { try await gateway(user: "other").setPluginEnabled(false, for: row) }
        // The simulated write acknowledges success, but the installation still reads as enabled.
        await #expect(throws: ServiceError.invalidResponse) { try await client.setPluginEnabled(false, for: row) }
    }

    @Test func composerUsesSuggestionsAndAllEnabledPluginSkills() async throws {
        let client = gateway()
        let matches = try await client.suggestSkills(query: "Li")
        #expect(matches == [ComposerSkill(name: "Lint", displayName: nil, summary: "Style checks", scope: "external")])
        let plugins = try await client.pluginSkills()
        #expect(plugins == [ComposerSkill(name: "Lint", displayName: nil, summary: "Style checks", scope: "plugin")])
    }

    @Test func skillDocumentsAreReadOnlyAndSelectedByPath() async throws {
        let client = gateway()
        let rows = try await client.skills()
        let row = try #require(rows.first)
        #expect(!row.canToggle)
        #expect(try await client.plugin(row).detail == "Run the formatter.")
        await #expect(throws: ServiceError.invalidRequest) { try await client.setPluginEnabled(true, for: row) }
    }
}
