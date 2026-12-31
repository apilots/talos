/// A Project on the current Computer. Its host directory is display metadata only.
public struct SessionProject: Identifiable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let directory: String
    public let sessionCount: Int
    public let available: Bool

    public init(id: String, name: String, directory: String = "", sessionCount: Int = 0,
                available: Bool = true) {
        self.id = id
        self.name = name
        self.directory = directory
        self.sessionCount = sessionCount
        self.available = available
    }
}
