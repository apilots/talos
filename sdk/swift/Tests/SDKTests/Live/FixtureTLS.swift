import Foundation
import Security
import TalosModels
@testable import TalosSDK

extension HTTPClient {
    init(testOrigin: URL, trustCertificate: Data) throws {
        guard testOrigin.scheme == "https", testOrigin.host == "127.0.0.1",
              let port = testOrigin.port, let pem = String(data: trustCertificate, encoding: .utf8),
              let der = Data(base64Encoded: pem.split(separator: "\n").filter { !$0.hasPrefix("-") }.joined()),
              SecCertificateCreateWithData(nil, der as CFData) != nil else {
            throw ServiceError.invalidRequest
        }
        self.init(origin: testOrigin, configuration: .ephemeral, delegate: FixtureTLS(der: der, port: port))
    }
}

/// The one-day certificate is trusted for the fixture endpoint only.
private final class FixtureTLS: NSObject, URLSessionTaskDelegate {
    let der: Data
    let port: Int

    init(der: Data, port: Int) {
        self.der = der
        self.port = port
    }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        let space = challenge.protectionSpace
        guard space.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              space.host == "127.0.0.1", space.port == port, let trust = space.serverTrust,
              let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let leaf = chain.first,
              SecCertificateCopyData(leaf) as Data == der,
              SecTrustSetAnchorCertificates(trust, [leaf] as CFArray) == errSecSuccess,
              SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess,
              SecTrustEvaluateWithError(trust, nil) else {
            completionHandler(.cancelAuthenticationChallenge, nil)
            return
        }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}
