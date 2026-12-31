#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

struct WorkspaceCollection<Controls: View, Rows: View>: View {
    let title: LocalizedStringKey
    let prompt: LocalizedStringKey
    let computer: String
    @Binding var query: String
    @ViewBuilder let controls: () -> Controls
    @ViewBuilder let rows: () -> Rows

    var body: some View {
        VStack(spacing: 12) {
            HStack(spacing: 9) {
                Image(systemName: "magnifyingglass").foregroundStyle(TalosPalette.muted)
                TextField(prompt, text: $query).autocorrectionDisabled().textInputAutocapitalization(.never)
                if !query.isEmpty {
                    Button { query = "" } label: {
                        Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                    }.accessibilityLabel("清除搜索").foregroundStyle(TalosPalette.muted)
                }
            }
            .padding(.leading, 14).frame(minHeight: 44)
            .background(TalosPalette.panel, in: RoundedRectangle(cornerRadius: 16))
            controls()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) { rows() }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .padding(.horizontal, 21).padding(.top, 5)
        .foregroundStyle(TalosPalette.ink).background(TalosPalette.base)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 2) {
                    Text(title).font(.headline)
                    if !computer.isEmpty {
                        Text(verbatim: computer).font(.caption).foregroundStyle(TalosPalette.muted).lineLimit(1)
                    }
                }
            }
        }
        .privacySensitive()
    }
}

struct WorkspaceRow<Detail: View, Status: View>: View {
    let symbol: String
    let color: Color
    let name: String
    @ViewBuilder let detail: () -> Detail
    @ViewBuilder let status: () -> Status
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        HStack(spacing: 12) {
            ActivityGlyph(symbol, color: color, size: 42)
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: name).font(.callout.weight(.medium)).lineLimit(typeSize.isAccessibilitySize ? nil : 2)
                detail().font(.footnote).foregroundStyle(TalosPalette.muted).lineLimit(typeSize.isAccessibilitySize ? nil : 2)
                if typeSize.isAccessibilitySize { status().font(.footnote) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if !typeSize.isAccessibilitySize { status().font(.footnote).layoutPriority(1) }
            Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(TalosPalette.muted)
        }
        .multilineTextAlignment(.leading)
        .padding(.vertical, 6).frame(minHeight: 77).contentShape(Rectangle())
    }
}

struct WorkspaceStatus<Value: Sendable>: View {
    let load: WorkspaceLoad<Value>
    var empty = false
    var filtered = false
    let retry: () -> Void

    var body: some View {
        VStack(spacing: 10) {
            if load.loading {
                ProgressView()
            } else if let failure = load.failure {
                if failure == .forbidden || failure == .unauthorized {
                    Text("无权查看此内容。")
                } else {
                    Text("加载失败，请重试。")
                }
                Button("重试", action: retry).frame(minHeight: 44)
            } else if empty {
                if filtered { Text("没有匹配的结果") } else { Text("暂无内容") }
            }
        }
        .foregroundStyle(TalosPalette.muted)
        .frame(maxWidth: .infinity)
        .padding(.top, load.loading || load.failure != nil || empty ? 24 : 0)
    }
}

struct WorkspaceSheet<Content: View>: View {
    let title: String
    @ViewBuilder let content: () -> Content
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            HStack(spacing: 12) {
                Text(verbatim: title).font(.title3.weight(.semibold))
                    .frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
                Button { dismiss() } label: {
                    Image(systemName: "xmark").frame(width: 44, height: 44)
                        .background(TalosPalette.light, in: Circle())
                }.accessibilityLabel("关闭")
            }
            .padding(.horizontal, 21).padding(.top, 14)
            VStack(alignment: .leading, spacing: 16) { content() }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(21)
        }
        .foregroundStyle(TalosPalette.ink)
        .presentationBackground(TalosPalette.panel)
        .background(TalosPalette.panel)
        .presentationDetents([.medium, .large])
        .privacySensitive()
    }
}
#endif
