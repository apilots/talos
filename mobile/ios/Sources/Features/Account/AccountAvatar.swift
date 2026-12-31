#if os(iOS)
import SwiftUI

struct AccountAvatar: View {
    let name: String
    let size: CGFloat

    var body: some View {
        let parts = name.split(whereSeparator: { $0.isWhitespace })
        let initials = parts.count > 1 ? String(parts.prefix(2).compactMap(\.first)) : String(name.prefix(2))
        Text(initials.uppercased())
            .font(.system(size: size * 0.4, weight: .semibold)).tracking(-0.4)
            .lineLimit(1).minimumScaleFactor(0.5)
            .foregroundStyle(Color(red: 0.086, green: 0.235, blue: 0.224))
            .frame(width: size, height: size)
            .background(LinearGradient(colors: [
                Color(red: 0.796, green: 0.969, blue: 0.902),
                Color(red: 0.475, green: 0.757, blue: 0.765)
            ], startPoint: .topLeading, endPoint: .bottomTrailing), in: Circle())
            .accessibilityHidden(true)
    }
}
#endif
