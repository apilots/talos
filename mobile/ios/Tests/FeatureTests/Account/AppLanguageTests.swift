import Foundation
import TalosUI
import Testing

@Test func languageRespectsPreferredOrderAndExplicitOverrides() {
    #expect(AppLanguage.system.locale(preferredLanguages: ["fr-FR", "zh-Hans-CN", "en-US"]).identifier == "zh-Hans")
    #expect(AppLanguage.system.locale(preferredLanguages: ["en-GB", "zh-CN"]).identifier == "en")
    #expect(AppLanguage.system.locale(preferredLanguages: ["de-DE"]).identifier == "en")
    #expect(AppLanguage.simplifiedChinese.locale(preferredLanguages: ["en-US"]).identifier == "zh-Hans")
    #expect(AppLanguage.english.locale(preferredLanguages: ["zh-CN"]).identifier == "en")
}

@Test func phoneLanguageRestoresFromDefaultsAndHandlesUnknownValues() throws {
    let suite = UUID().uuidString
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    #expect(AppLanguage.saved(in: defaults) == .system)
    for choice in AppLanguage.allCases {
        defaults.set(choice.rawValue, forKey: AppLanguage.storageKey)
        let restored = try #require(UserDefaults(suiteName: suite))
        #expect(AppLanguage.saved(in: restored) == choice)
    }
    defaults.set("unknown", forKey: AppLanguage.storageKey)
    #expect(AppLanguage.saved(in: defaults) == .system)
}
