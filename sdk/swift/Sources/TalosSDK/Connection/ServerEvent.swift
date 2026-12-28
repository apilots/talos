import TalosModels
import Foundation

public struct ServerEvent: Sendable, Equatable {
    public let event: String?
    public let data: String
    public let id: String?

    public init(event: String? = nil, data: String, id: String? = nil) {
        self.event = event
        self.data = data
        self.id = id
    }
}

/// Dispatch only complete events. Partial data at disconnect must be replayed.
struct EventParser {
    private var line: [UInt8] = []
    private var data = Data()
    private var event: String?
    private var id: String?
    private var firstLine = true
    private var afterCR = false

    mutating func consume(_ byte: UInt8) throws -> ServerEvent? {
        if afterCR {
            afterCR = false
            if byte == 10 { return nil }
        }
        if byte != 10 && byte != 13 {
            guard data.count + line.count < 8 * 1024 * 1024 else { throw ServiceError.invalidResponse }
            line.append(byte)
            return nil
        }
        afterCR = byte == 13
        if firstLine {
            if line.starts(with: [239, 187, 191]) { line.removeFirst(3) }
            firstLine = false
        }
        defer { line.removeAll(keepingCapacity: true) }
        if line.isEmpty {
            defer {
                event = nil
                data.removeAll(keepingCapacity: true)
            }
            guard !data.isEmpty else { return nil }
            data.removeLast()
            guard let text = String(data: data, encoding: .utf8) else { throw ServiceError.invalidResponse }
            return ServerEvent(event: event, data: text, id: id)
        }
        guard line.first != 58 else { return nil }
        let split = line.firstIndex(of: 58) ?? line.endIndex
        var value = line.dropFirst(split + 1)
        if value.first == 32 { value = value.dropFirst() }
        switch String(decoding: line[..<split], as: UTF8.self) {
        case "event": event = value.isEmpty ? nil : String(decoding: value, as: UTF8.self)
        case "id" where !value.contains(0): id = String(decoding: value, as: UTF8.self)
        case "data":
            data.append(contentsOf: value)
            data.append(10)
        default: break
        }
        return nil
    }
}
