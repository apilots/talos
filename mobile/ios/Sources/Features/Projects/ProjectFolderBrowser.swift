#if os(iOS)
import SwiftUI
import TalosModels
import TalosUI

struct ProjectFolderBrowser: View {
    let browser: any DirectoryBrowsing
    let choose: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var path: String?
    @State private var current: DirectoryListing?
    @State private var failed = false
    @State private var retry = 0
    private struct Location: Equatable { let path: String?; let revision: Int }

    var body: some View {
        List {
            if let current {
                Section {
                    if let parent = current.parent, parent != current.path {
                        Button("上一级目录", systemImage: "arrow.turn.up.left") { path = parent }
                    }
                    ForEach(current.children, id: \.self) { child in
                        Button { path = child } label: {
                            HStack {
                                Image(systemName: "folder").foregroundStyle(TalosPalette.dim)
                                Text(verbatim: child.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? child)
                                Spacer()
                                Image(systemName: "chevron.right").font(.caption).foregroundStyle(.secondary)
                            }
                            .frame(minHeight: 48)
                            .foregroundStyle(TalosPalette.ink)
                        }
                    }
                } header: {
                    Text(verbatim: current.path).textCase(nil)
                }
                .listRowBackground(TalosPalette.light)
            } else if failed {
                Text("无法读取此目录，请检查电脑权限。")
                Button("重试") { retry += 1 }
                if path != nil { Button("返回主目录") { path = nil } }
            } else {
                ProgressView()
            }
        }
        .scrollContentBackground(.hidden)
        .background(TalosPalette.panel)
        .navigationTitle("浏览电脑目录")
        .navigationBarTitleDisplayMode(.inline)
        .safeAreaInset(edge: .bottom) {
            if let current {
                Button("选择当前目录") { choose(current.path); dismiss() }
                    .buttonStyle(PrimaryAction()).padding(.horizontal, 20)
            }
        }
        .task(id: Location(path: path, revision: retry)) {
            current = nil
            failed = false
            do {
                let value = try await browser.directory(at: path)
                if !Task.isCancelled { current = value }
            } catch { if !Task.isCancelled { failed = true } }
        }
    }
}
#endif
