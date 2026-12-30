import Foundation
import ImageIO
import TalosModels
import UniformTypeIdentifiers

struct AvatarSelection {
    enum Tab { case shape, character, upload }
    var tab: Tab = .shape
    var shape = "orbit"
    var color = "ink"
    var material: String?
    var character = "talosCat"
    var image: AgentAvatar?
    private var initialCharacter: AgentAvatar?

    init(_ value: AgentAvatar) {
        switch value {
        case .image:
            tab = .upload
            image = value
        case let .preset(name, tint, finish):
            if AvatarMotion.shared.characters.contains(name) {
                tab = .character
                character = name
                initialCharacter = value
            } else {
                shape = name
                color = tint
                material = finish
            }
        }
    }

    var value: AgentAvatar? {
        switch tab {
        case .upload: return image
        case .character:
            if case .preset(let name, _, _) = initialCharacter, name == character { return initialCharacter }
            return .preset(shape: character, color: "ink")
        case .shape: return .preset(shape: shape, color: color, material: material)
        }
    }

    static let featured = AvatarMotion.shared.featured

    var featuredName: String? {
        Self.featured.first { $0.shape == shape && $0.color == color && $0.material == (material ?? "flat") }?.shape
    }

    mutating func applyFeatured(_ name: String) {
        guard let item = Self.featured.first(where: { $0.shape == name }) else { return }
        shape = item.shape
        color = item.color
        material = item.material
    }

    static func filename(_ data: Data) -> String? {
        guard data.count <= 2 * 1024 * 1024,
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              CGImageSourceGetStatus(source) == .statusComplete, CGImageSourceGetCount(source) > 0,
              let identifier = CGImageSourceGetType(source), let type = UTType(identifier as String),
              [UTType.jpeg, .webP, .png].contains(type), let suffix = type.preferredFilenameExtension else { return nil }
        return "avatar." + suffix
    }
}

#if os(iOS)
import SwiftUI

extension AvatarSelection {
    static let palette = Dictionary(uniqueKeysWithValues: zip(AvatarMotion.shared.colors, AvatarMotion.shared.palette))

    static func label(_ name: String) -> LocalizedStringKey {
        LocalizedStringKey(labels[name] ?? name)
    }

    private static let labels = [
        "orbit": "圆形", "clover": "四叶草", "kite": "风筝", "hex": "六边形",
        "capsule": "胶囊", "pebble": "鹅卵石", "arch": "拱门", "petal": "花瓣",
        "frame": "方框", "wedge": "楔形", "ghost": "幽灵", "cloud": "云朵",
        "octo": "章鱼", "star": "星星", "screen": "屏幕", "pentagon": "五边形",
        "drop": "水滴", "triangle": "三角形", "soft": "圆角方形", "heart": "爱心",
        "ink": "墨色", "sand": "沙色", "orange": "橙色", "coral": "珊瑚色",
        "red": "红色", "pink": "粉色", "lilac": "淡紫色", "blue": "蓝色",
        "cyan": "青色", "mint": "薄荷色", "olive": "橄榄色", "slate": "石板灰",
        "flat": "平面", "sticker": "贴纸", "matrix": "点阵", "plush": "毛绒",
        "jelly": "果冻",
        "talosCat": "猫耳长发", "talosClassic": "经典短发", "forestCourier": "森林邮差", "skyPilot": "飞行员",
        "lightKeeper": "守灯人", "potSprout": "陶罐精灵", "luckyCat": "招财猫", "trailTanuki": "旅行狸",
        "lionDance": "醒狮", "redPanda": "小熊猫",
        "idle": "待机", "thinking": "思考", "working": "执行", "waiting": "等待",
        "completed": "成功", "failed": "失败", "retrying": "重试", "queued": "排队",
        "collaborating": "协作", "paused": "暂停", "offline": "离线",
        "natural": "自然", "focus": "专注", "curious": "好奇", "unsure": "困惑",
        "smile": "微笑", "surprise": "惊讶", "concern": "担心", "firm": "坚定",
        "drowsy": "困倦",
        "nod": "点头", "shake": "摇头", "tilt": "歪头", "glance": "侧看",
        "startle": "一惊", "hop": "轻跳", "laugh": "轻笑", "wink": "眨单眼",
        "peek": "偷看", "stretch": "伸懒腰",
    ]
}
#endif
