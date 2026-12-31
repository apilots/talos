import Foundation

public enum AvatarAssets {
    public static func url(_ name: String, extension suffix: String) -> URL? {
        Bundle.module.url(forResource: name, withExtension: suffix, subdirectory: "assets")
    }
}
