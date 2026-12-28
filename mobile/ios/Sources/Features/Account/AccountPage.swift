#if os(iOS)
import SwiftUI
import TalosUI

/// Keep the system navigation stack and its back gesture for pushed pages.
struct AccountPage<Content: View>: View {
    let title: String
    var isRoot = false
    @ViewBuilder let content: () -> Content
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                content()
            }
            .frame(maxWidth: 560)
            .padding(.horizontal, 23)
            .padding(.top, 6)
            .padding(.bottom, 31)
            .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(TalosPalette.base)
        .foregroundStyle(TalosPalette.ink)
        .buttonStyle(.plain)
        .tint(TalosPalette.ink)
        .navigationBarTitleDisplayMode(.inline)
        .navigationTitle(Text(verbatim: title))
        .toolbar {
            if isRoot {
                ToolbarItem(placement: .topBarLeading) {
                    Button { dismiss() } label: {
                        Image(systemName: "chevron.backward").font(.body.weight(.semibold))
                            .foregroundStyle(TalosPalette.ink)
                    }
                    .accessibilityLabel("返回")
                    .accessibilityIdentifier("profile.back")
                }
            }
        }
    }
}

struct AccountGroup<Content: View>: View {
    @ViewBuilder let content: () -> Content
    var body: some View {
        VStack(spacing: 0) { content() }
            .padding(.horizontal, 16)
            .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 21))
    }
}

struct AccountDivider: View {
    var body: some View {
        Rectangle().fill(TalosPalette.line).frame(height: 1).accessibilityHidden(true)
    }
}

struct AccountRow<Value: View>: View {
    let title: LocalizedStringKey
    let icon: String
    @ViewBuilder let value: () -> Value
    @Environment(\.dynamicTypeSize) private var size

    init(_ title: LocalizedStringKey, icon: String, @ViewBuilder value: @escaping () -> Value) {
        self.title = title
        self.icon = icon
        self.value = value
    }

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: icon).font(.system(size: 17)).frame(width: 20)
                .foregroundStyle(TalosPalette.dim).accessibilityHidden(true)
            let layout = size.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
                : AnyLayout(HStackLayout(spacing: 8))
            layout {
                Text(title).font(.callout).tracking(-0.15).layoutPriority(1)
                if !size.isAccessibilitySize { Spacer(minLength: 0) }
                value().font(.subheadline).foregroundStyle(TalosPalette.muted)
                    .multilineTextAlignment(size.isAccessibilitySize ? .leading : .trailing)
                    .lineLimit(2).truncationMode(.middle)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Image(systemName: "chevron.forward").font(.caption.weight(.medium))
                .foregroundStyle(TalosPalette.muted).accessibilityHidden(true)
        }
        .padding(.vertical, 9)
        .frame(minHeight: 60)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}
#endif
