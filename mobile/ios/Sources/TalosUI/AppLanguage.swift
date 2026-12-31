import Foundation

/// A phone preference, independent of account identity and Computer scope.
package enum AppLanguage: String, CaseIterable, Sendable {
    case system
    case simplifiedChinese = "zh-Hans"
    case english = "en"

    package static let storageKey = "talos.language"

    package static func saved(in defaults: UserDefaults = .standard) -> Self {
        defaults.string(forKey: storageKey).flatMap(Self.init(rawValue:)) ?? .system
    }

    package func locale(preferredLanguages: [String] = Locale.preferredLanguages) -> Locale {
        if self != .system { return Locale(identifier: rawValue) }
        for identifier in preferredLanguages {
            switch Locale(identifier: identifier).language.languageCode?.identifier {
            case "zh": return Locale(identifier: Self.simplifiedChinese.rawValue)
            case "en": return Locale(identifier: Self.english.rawValue)
            default: continue
            }
        }
        return Locale(identifier: Self.english.rawValue)
    }

    // Transcript rendering can request many labels per update. Load each catalog only once.
    private static let catalogs: [AppLanguage: Bundle] = {
        var result: [AppLanguage: Bundle] = [:]
        for language in AppLanguage.allCases where language != .system {
            if let url = Bundle.main.url(forResource: language.rawValue, withExtension: "lproj") {
                result[language] = Bundle(url: url)
            }
        }
        return result
    }()

    fileprivate static func catalog(for locale: Locale) -> Bundle {
        let language: Self = locale.language.languageCode?.identifier == "zh" ? .simplifiedChinese : .english
        return catalogs[language] ?? .main
    }
}

/// Resolve app copy outside SwiftUI. Never use host or user content as a catalog key.
package func talosLocalized(_ key: String.LocalizationValue, locale: Locale = AppLanguage.saved().locale()) -> String {
    // The locale parameter controls formatting. Select the matching catalog for lookup too.
    String(localized: key, bundle: AppLanguage.catalog(for: locale), locale: locale)
}
