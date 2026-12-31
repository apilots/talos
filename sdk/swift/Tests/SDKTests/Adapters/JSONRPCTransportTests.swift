import Foundation
import TalosModels
import TalosSDK
import TalosWire
import Testing

private struct Channel {
    let rpc: JSONRPCTransport
    let input: AsyncThrowingStream<Data, Error>.Continuation
    var output: AsyncStream<GatewayValue>.Iterator

    init() {
        let (stream, input) = AsyncThrowingStream<Data, Error>.makeStream()
        let (frames, output) = AsyncStream<GatewayValue>.makeStream()
        self.input = input
        self.output = frames.makeAsyncIterator()
        rpc = JSONRPCTransport(input: stream, token: "example", computerID: "mac") { data in
            #expect(data.last == 10)
            output.yield(try JSONDecoder().decode(GatewayValue.self, from: data))
        }
    }

    func send(_ json: String) {
        input.yield(Data((json + "\n").utf8))
    }
}

@Test func rpcInitializeAndReceiveNotifications() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    let version = GatewayValue.object(["major": .integer(0), "minor": .integer(5)])
    let params = GatewayValue.object(["capabilities": .object(["protocol_version": version])])
    var notifications = await rpc.notifications().makeAsyncIterator()
    let task = Task { try await rpc.call("initialize", params: params) }
    let frame = await channel.output.next()
    #expect(frame?["jsonrpc"] == .string("2.0"))
    #expect(frame?["method"] == .string("initialize"))
    #expect(frame?["id"] == .integer(1))
    #expect(frame?["params"] == params)
    #expect(frame?["computerId"] == .string("mac"))
    #expect(frame?["actor_credentials"] == .null)
    channel.input.yield(Data("{\"jsonrpc\":".utf8))
    channel.send("""
    "2.0","method":"desktop/computer/ready"}
    {"jsonrpc":"2.0","id":1,"result":{"status":"success","data":{"protocol_version":{"major":0,"minor":5}}}}
    """)
    let result = try await task.value
    #expect(result["protocol_version"] == version)
    let ready = await channel.output.next()
    #expect(ready?["method"] == .string("initialized"))
    #expect(ready?["id"] == nil)
    let notice = try await notifications.next()
    #expect(notice?["method"] == .string("desktop/computer/ready"))
    await rpc.close()
}

@Test func rpcCorrelatesOutOfOrderResponsesAndIgnoresCancelledCalls() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    let cancelled = Task { try await rpc.call("agent/list", params: .object([:])) }
    _ = await channel.output.next()
    cancelled.cancel()
    await #expect(throws: CancellationError.self) { try await cancelled.value }
    let first = Task { try await rpc.call("auth/session/read", params: .object([:])) }
    _ = await channel.output.next()
    let second = Task { try await rpc.call("desktop/computerIdentity", params: .null) }
    _ = await channel.output.next()
    channel.send("""
    {"jsonrpc":"2.0","id":1,"result":{"status":"success","data":"late"}}
    {"jsonrpc":"2.0","id":3,"result":{"status":"success","data":null}}
    {"jsonrpc":"2.0","id":2,"result":{"status":"error","error":{"code":"permissionDenied","message":"private"}}}
    """)
    #expect(try await second.value == .null)
    await #expect(throws: ServiceError.forbidden) { try await first.value }
    await rpc.close()
}

@Test func rpcRejectsProtocolErrorsAndEOF() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    let call = Task { try await rpc.call("config/delete", params: .object([:])) }
    _ = await channel.output.next()
    channel.send(#"{"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"private"}}"#)
    await #expect(throws: JSONRPCError.protocolError(code: -32001)) { try await call.value }
    let pending = Task { try await rpc.call("config/get", params: .object([:])) }
    _ = await channel.output.next()
    channel.input.finish()
    await #expect(throws: JSONRPCError.closed) { try await pending.value }
}

@Test func rpcRejectsMismatchedVersionAndInvalidEnvelopes() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    let version = GatewayValue.object(["major": .integer(0), "minor": .integer(5)])
    let params = GatewayValue.object(["capabilities": .object(["protocol_version": version])])
    let initialize = Task { try await rpc.call("initialize", params: params) }
    _ = await channel.output.next()
    channel.send(#"{"jsonrpc":"2.0","id":1,"result":{"status":"success","data":{"protocol_version":{"major":0,"minor":6}}}}"#)
    await #expect(throws: JSONRPCError.incompatibleVersion) { try await initialize.value }
    let invalid = Task { try await rpc.call("agent/list", params: .object([:])) }
    let frame = await channel.output.next()
    #expect(frame?["method"] == .string("agent/list"))
    channel.send(#"{"jsonrpc":"2.0","id":2,"result":{"data":true}}"#)
    await #expect(throws: ServiceError.invalidResponse) { try await invalid.value }
    await rpc.close()
}

@Test func desktopRPCMediaBeforeOpenResponse() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    let connecting = Task { try await rpc.connectDesktop(desktopGrant()) }
    let open = await channel.output.next()
    #expect(open?["method"] == .string("desktop/streamOpen"))
    #expect(open?["params"]?["ticket"] == .string("one-use-ticket"))
    channel.send(#"{"jsonrpc":"2.0","id":"frame","method":"client/desktop/frame","params":{"streamId":"stream+1","dataBase64":"AQID"}}"#)
    let ack = await channel.output.next()
    #expect(ack?["id"] == .string("frame"))
    #expect(ack?["result"]?["kind"] == .string("done"))
    channel.send(#"{"jsonrpc":"2.0","id":1,"result":{"status":"success","data":null}}"#)
    let stream = try await connecting.value
    var frames = stream.frames.makeAsyncIterator()
    #expect(try await frames.next() == Data([1, 2, 3]))
    let sending = Task { try await stream.send(Data([4, 5])) }
    let send = await channel.output.next()
    #expect(send?["method"] == .string("desktop/streamSend"))
    #expect(send?["params"]?["dataBase64"] == .string("BAU="))
    channel.send(#"{"jsonrpc":"2.0","id":2,"result":{"status":"success","data":null}}"#)
    try await sending.value
    let closing = Task { await stream.close() }
    let close = await channel.output.next()
    #expect(close?["method"] == .string("desktop/streamClose"))
    channel.send(#"{"jsonrpc":"2.0","id":3,"result":{"status":"success","data":null}}"#)
    await closing.value
    #expect(try await frames.next() == nil)
    await rpc.close()
}

@Test func rpcCredentialRotationAndPublicCalls() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    await rpc.setSessionToken("rotated")
    let task = Task { try await rpc.call("user/current", params: .object([:])) }
    let protected = await channel.output.next()
    #expect(protected?["actor_credentials"]?["credential"]?["token"] == .string("rotated"))
    channel.send(#"{"jsonrpc":"2.0","id":1,"result":{"status":"success","data":{}}}"#)
    _ = try await task.value
    let login = Task { try await rpc.call("auth/login/status", params: .object([:])) }
    let frame = await channel.output.next()
    #expect(frame?["actor_credentials"] == .null)
    channel.send(#"{"jsonrpc":"2.0","id":2,"result":{"status":"success","data":{}}}"#)
    _ = try await login.value
    await #expect(throws: ServiceError.invalidRequest) {
        try await rpc.call("project/list", params: .object(["nodeId": .string("other")]))
    }
    await rpc.close()
}

@Test func rpcTimeoutReleasesPendingCall() async {
    let (input, source) = AsyncThrowingStream<Data, Error>.makeStream()
    let rpc = JSONRPCTransport(input: input, responseTimeout: .milliseconds(5)) { _ in }
    await #expect(throws: JSONRPCError.timeout) {
        try await rpc.call("project/list", params: .object([:]))
    }
    source.finish()
    await rpc.close()
}

@Test func rpcPropagatesTypedBusinessErrors() async throws {
    var channel = Channel()
    let rpc = channel.rpc
    let call = Task { try await GatewayAPI(transport: rpc).projectList(.init()) }
    _ = await channel.output.next()
    channel.send(#"{"jsonrpc":"2.0","id":1,"result":{"status":"error","error":{"code":"invalidRequest","message":"details","localization":null}}}"#)
    do {
        _ = try await call.value
        Issue.record("Expected a public error")
    } catch let error as GatewayAPIError {
        #expect(error.httpStatus == nil)
        #expect(error.detail.message == "details")
        #expect(error.detail.code == .invalidRequest)
    }
    await rpc.close()
}
