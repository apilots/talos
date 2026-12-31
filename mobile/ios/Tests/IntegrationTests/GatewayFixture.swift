import Foundation
import TalosSDK

/// Intercept every request so an unexpected route cannot reach the network.
class GatewayFixture: URLProtocol, @unchecked Sendable {
    static func http(_ host: String) -> HTTPClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [self]
        return HTTPClient(origin: URL(string: "https://\(host).invalid")!, configuration: configuration)
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}

    func body() -> NSDictionary? {
        guard let stream = request.httpBody.map(InputStream.init(data:)) ?? request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        return try? JSONSerialization.jsonObject(with: stream) as? NSDictionary
    }

    func success(_ payload: String) {
        reply(#"{"status":"success","data":\#(payload)}"#)
    }

    func reply(_ text: String, type: String = "application/json") {
        let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil,
                                       headerFields: ["Content-Type": type])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(text.utf8))
        if type != "text/event-stream" { client?.urlProtocolDidFinishLoading(self) }
    }

    func reject(_ code: URLError.Code = .badURL) {
        client?.urlProtocol(self, didFailWithError: URLError(code))
    }
}
