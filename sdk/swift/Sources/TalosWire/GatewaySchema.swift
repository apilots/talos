import TalosModels

/// Wire models use a namespace distinct from the SDK's high-level projections.
public enum GatewaySchema {}

/// An explicit null clears some settings. An omitted member leaves the setting unchanged.
public enum GatewayField<Value: Codable & Sendable>: Codable, Sendable {
    case absent, null, value(Value)

    public var value: Value? {
        if case .value(let item) = self { return item }
        return nil
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        self = container.decodeNil() ? .null : .value(try container.decode(Value.self))
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .absent:
            throw EncodingError.invalidValue(self, .init(codingPath: encoder.codingPath,
                                                          debugDescription: "Omission requires a keyed container"))
        case .null: try container.encodeNil()
        case .value(let value): try container.encode(value)
        }
    }
}

extension GatewayField: Equatable where Value: Equatable {}

extension KeyedDecodingContainer {
    func decode<T>(_ type: GatewayField<T>.Type, forKey key: Key) throws -> GatewayField<T> {
        guard contains(key) else { return .absent }
        return try decodeIfPresent(T.self, forKey: key).map(GatewayField.value) ?? .null
    }
}

extension KeyedEncodingContainer {
    mutating func encode<T>(_ field: GatewayField<T>, forKey key: Key) throws {
        switch field {
        case .absent: break
        case .null: try encodeNil(forKey: key)
        case .value(let value): try encode(value, forKey: key)
        }
    }
}

struct WireKey: CodingKey, ExpressibleByStringLiteral {
    let stringValue: String
    var intValue: Int? { nil }
    init(stringLiteral value: String) { stringValue = value }
    init(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
}

extension GatewaySchema {
    public enum AgentConfigValue: Codable, Sendable {
        case string(String), bool(Bool)

        public init(from decoder: Decoder) throws {
            let value = try decoder.singleValueContainer()
            if let flag = try? value.decode(Bool.self) { self = .bool(flag) }
            else { self = .string(try value.decode(String.self)) }
        }

        public func encode(to encoder: Encoder) throws {
            var container = encoder.singleValueContainer()
            switch self {
            case .string(let text): try container.encode(text)
            case .bool(let flag): try container.encode(flag)
            }
        }
    }
}

extension GatewaySchema {
    /// Serde encodes unit variants as strings and the edit variant as a keyed plan.
    public enum SwarmOwnerAction: Codable, Sendable {
        case confirm, reject, cancel, edit(SwarmPlan)

        private enum Key: String, CodingKey { case edit }

        public init(from decoder: Decoder) throws {
            let value = try decoder.singleValueContainer()
            if let action = try? value.decode(String.self) {
                switch action {
                case "confirm": self = .confirm
                case "reject": self = .reject
                case "cancel": self = .cancel
                default: throw DecodingError.dataCorruptedError(in: value, debugDescription: "Unknown swarm action")
                }
            } else {
                let payload = try decoder.container(keyedBy: Key.self)
                self = .edit(try payload.decode(SwarmPlan.self, forKey: .edit))
            }
        }

        public func encode(to encoder: Encoder) throws {
            if case .edit(let plan) = self {
                var payload = encoder.container(keyedBy: Key.self)
                try payload.encode(plan, forKey: .edit)
                return
            }
            var value = encoder.singleValueContainer()
            switch self {
            case .confirm: try value.encode("confirm")
            case .reject: try value.encode("reject")
            case .cancel: try value.encode("cancel")
            case .edit: break
            }
        }
    }
}
