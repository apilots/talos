import Foundation
import TalosModels
import TalosSDK
import Testing

/// Exercise the public entry points against the schema independently of HTTP.
struct GatewayProbe {
    private let wireNames: [String: [String: String]]
    private let types: [String: GatewayValue]
    private let requests: [String: GatewayValue]
    private let results: [String: GatewayValue]

    init() throws {
        let repo = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../..").standardizedFileURL
        let names = repo.appendingPathComponent("sdk/contracts/enum-fields.json")
        wireNames = try JSONDecoder().decode([String: [String: String]].self, from: Data(contentsOf: names))
        let file = repo.appendingPathComponent("talos-rs/crates/gateway/app-protocol/schemas/app-protocol.schema.json")
        let schema = try JSONDecoder().decode(GatewayValue.self, from: Data(contentsOf: file))
        guard case .object(let types) = schema["definitions"],
              case .array(let methods) = types["ClientRequestParams"]?["oneOf"],
              case .object(let results) = types["GatewayRpcResults"]?["properties"] else {
            throw ServiceError.invalidResponse
        }
        var requests: [String: GatewayValue] = [:]
        for method in methods {
            guard let fields = method["properties"], case .array(let labels) = fields["method"]?["enum"],
                  let name = labels.first?.string else { throw ServiceError.invalidResponse }
            requests[name] = fields["params"]
        }
        self.types = types
        self.requests = requests
        self.results = results
    }

    // Use shallow optional values and stop at required fields below them.
    // The shared examples cover meaningful values and non-default variants.
    private func sample(_ spec: GatewayValue?, depth: Int = 0) throws -> GatewayValue {
        guard let spec, depth < 50 else { throw ServiceError.invalidResponse }
        if let key = spec["$ref"]?.string?.split(separator: "/").last {
            let example = try sample(types[String(key)], depth: depth + 1)
            guard let names = wireNames[String(key)], case .object(let fields) = example else { return example }
            return .object(Dictionary(uniqueKeysWithValues: fields.map { (names[$0.key] ?? $0.key, $0.value) }))
        }
        if case .array(let values) = spec["enum"], let first = values.first { return first }
        for keyword in ["anyOf", "oneOf", "allOf"] {
            if case .array(let options) = spec[keyword] { return try sample(options.first, depth: depth + 1) }
        }
        var kind = spec["type"]?.string
        if case .array(let kinds) = spec["type"] { kind = kinds.first?.string }
        switch kind {
        case "string": return .string("sample")
        case "number": return .number(0.5)
        case "integer": return .integer(3)
        case "boolean": return .bool(false)
        case "null": return .null
        case "array": return depth > 2 ? .array([]) : .array([try sample(spec["items"], depth: depth + 1)])
        default:
            guard case .object(let fields) = spec["properties"] else { return .object([:]) }
            var required: [GatewayValue] = []
            if case .array(let keys) = spec["required"] { required = keys }
            var value: [String: GatewayValue] = [:]
            for (key, field) in fields where depth <= 2 || required.contains(.string(key)) {
                value[key] = try sample(field, depth: depth + 1)
            }
            return .object(value)
        }
    }

    private struct Echo: GatewayTransport {
        let name: String
        let input, result: GatewayValue
        func call(_ method: String, params: GatewayValue) async throws -> GatewayValue {
            #expect(name == method)
            #expect(input == params, "\(method)")
            return result
        }
    }

    private func echo(_ name: String) throws -> Echo {
        try Echo(name: name, input: sample(requests[name]), result: sample(results[name]))
    }

    func check<P: Decodable, R: Encodable>(_ name: String, _ method: (GatewayAPI) -> (P) async throws -> R) async throws {
        let expected = try echo(name)
        let result = try await method(GatewayAPI(transport: expected))(expected.input.decode(P.self))
        #expect(try GatewayValue.encode(result) == expected.result, "\(name)")
    }

    func check<R: Encodable>(_ name: String, _ method: (GatewayAPI) -> () async throws -> R) async throws {
        let expected = try echo(name)
        let result = try await method(GatewayAPI(transport: expected))()
        #expect(try GatewayValue.encode(result) == expected.result, "\(name)")
    }

    func check<P: Decodable>(_ name: String, _ method: (GatewayAPI) -> (P) async throws -> Void) async throws {
        let expected = try echo(name)
        try await method(GatewayAPI(transport: expected))(expected.input.decode(P.self))
        #expect(expected.result == .null)
    }
}
