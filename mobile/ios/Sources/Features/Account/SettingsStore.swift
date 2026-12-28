import Foundation
import Observation
import TalosModels

enum SettingsRead<Value> {
    case loading, denied, failed, loaded(Value)
}

@Observable @MainActor
final class SettingsStore {
    private(set) var computer: Computer
    private(set) var usage = SettingsRead<ProfileUsage>.loading
    private(set) var policy = SettingsRead<SessionMessageSendPolicy>.loading
    private(set) var identity = SettingsRead<WorkspaceIdentity>.loading
    private(set) var saving = false
    private(set) var unconfirmed = false
    private(set) var revision = UUID()
    private let factory: (Computer) -> any ComputerSettingsServing

    init(computer: Computer, factory: @escaping (Computer) -> any ComputerSettingsServing) {
        self.computer = computer
        self.factory = factory
    }

    func select(_ computer: Computer) {
        guard computer.available, !saving else { return }
        revision = UUID()
        self.computer = computer
        usage = .loading
        policy = .loading
        identity = .loading
        unconfirmed = false
    }

    private func load<Value>(_ key: ReferenceWritableKeyPath<SettingsStore, SettingsRead<Value>>,
                             operation: (any ComputerSettingsServing) async throws -> Value) async {
        let request = revision
        let result: SettingsRead<Value>
        do {
            result = .loaded(try await operation(factory(computer)))
        } catch ServiceError.forbidden {
            result = .denied
        } catch {
            result = .failed
        }
        guard !Task.isCancelled, request == revision else { return }
        self[keyPath: key] = result
    }

    func loadUsage() async {
        await load(\.usage) { try await $0.profileUsage() }
    }

    func loadIdentity() async {
        await load(\.identity) { try await $0.workspaceIdentity() }
    }

    func loadPolicy() async {
        guard !saving else { return }
        policy = .loading
        unconfirmed = false
        await load(\.policy) { try await $0.sessionMessageSendPolicy() }
    }

    func update(_ next: SessionMessageSendPolicy) async {
        guard !saving, !unconfirmed, case .loaded(let previous) = policy, previous != next else { return }
        saving = true
        defer { saving = false }
        do {
            try await factory(computer).updateMessagePolicy(next, replacing: previous)
            policy = .loaded(next)
        } catch ServiceError.forbidden {
            policy = .denied
        } catch {
            // Do not silently retry a possibly accepted write.
            unconfirmed = true
        }
    }
}

struct UsageBucket: Identifiable {
    let id: String
    let end: String
    let tokens: UInt64?
    let partial: Bool

    init(_ days: ArraySlice<ProfileUsage.Day>) {
        id = days.first?.date ?? ""
        end = days.last?.date ?? ""
        let covered = days.compactMap(\.tokens)
        partial = covered.count < days.count
        tokens = covered.isEmpty ? nil : covered.reduce(UInt64.zero) { $0 + UInt64($1) }
    }

    static func series(_ profile: ProfileUsage, weekly: Bool) -> [UsageBucket] {
        let days = profile.days.suffix(weekly ? 28 : 7)
        let step = weekly ? 7 : 1
        return stride(from: days.startIndex, to: days.endIndex, by: step).map { index in
            UsageBucket(days[index..<(index + step)])
        }
    }
}

/// A share is meaningful only if all models have counts and the sum is nonzero.
struct ModelShares {
    let fractions: [Double]

    init?(_ models: [ProfileUsage.Model]) {
        let counts = models.compactMap(\.tokens)
        let total = counts.reduce(0.0) { $0 + Double($1) }
        guard counts.count == models.count, total > 0 else { return nil }
        fractions = counts.map { Double($0) / total }
    }
}

extension UsageBucket {
    func dayLabel(locale: Locale) -> String {
        let format = DateFormatter()
        format.calendar = Calendar(identifier: .gregorian)
        format.timeZone = TimeZone(secondsFromGMT: 0)
        format.locale = Locale(identifier: "en_US_POSIX")
        format.dateFormat = "yyyy-MM-dd"
        guard let date = format.date(from: id) else { return id }
        format.locale = locale
        format.dateFormat = locale.language.languageCode?.identifier == "zh" ? "EEEEE" : "EEE"
        return format.string(from: date)
    }
}
