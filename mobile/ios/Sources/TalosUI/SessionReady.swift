#if os(iOS)
import SwiftUI

private struct SessionReadyKey: EnvironmentKey {
    static let defaultValue = true
}

public extension EnvironmentValues {
    var sessionReady: Bool {
        get { self[SessionReadyKey.self] }
        set { self[SessionReadyKey.self] = newValue }
    }
}
#endif
