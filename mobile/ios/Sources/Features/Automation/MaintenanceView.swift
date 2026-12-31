import TalosModels
import Foundation
import Observation

@Observable @MainActor
final class MaintenanceStore {
    let service: any MaintenanceServing
    private(set) var jobs = [MaintenanceJob]()
    private(set) var loading = false
    private(set) var submitting = false
    private(set) var failure: String?
    private var revision = 0

    init(service: any MaintenanceServing) { self.service = service }

    func load() async {
        guard !submitting else { return }
        revision += 1
        let key = revision
        loading = true
        defer { if key == revision { loading = false } }
        do {
            let rows = try await service.maintenance()
            guard key == revision, !Task.isCancelled else { return }
            jobs = rows
            failure = nil
        } catch {
            guard key == revision, !Task.isCancelled else { return }
            jobs = []
            failure = (error as? ServiceError) == .forbidden ? "无权查看此内容。" : "加载失败，请重试。"
        }
    }

    func submit(_ action: MaintenanceJob.Action, for job: MaintenanceJob) async {
        guard !loading, !submitting, jobs.contains(job), job.actions.contains(action), !Task.isCancelled else { return }
        submitting = true
        defer { submitting = false }
        do {
            let updated = try await service.controlMaintenance(job, action: action)
            guard let index = jobs.firstIndex(of: job), updated.id == job.id else { throw ServiceError.invalidResponse }
            jobs[index] = updated
            failure = nil
        } catch {
            jobs = []
            failure = "未能确认操作结果，请核对最新状态。"
        }
    }
}

#if os(iOS)
import SwiftUI
import TalosUI

struct MaintenanceView: View {
    @Environment(\.locale) private var locale
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var store: MaintenanceStore
    let computer: String
    let ready: Bool
    @State private var selection: Request?
    @State private var submission: Task<Void, Never>?
    private struct Request: Identifiable {
        let id = UUID()
        let action: MaintenanceJob.Action
        let job: MaintenanceJob
    }

    init(service: any MaintenanceServing, computer: String, ready: Bool) {
        self.computer = computer
        self.ready = ready
        _store = State(initialValue: MaintenanceStore(service: service))
    }

    var body: some View {
        Group {
            if let error = store.failure {
                Text(LocalizedStringKey(error)).foregroundStyle(TalosPalette.muted)
                Button("重试") { Task { await store.load() } }
            } else if store.jobs.isEmpty {
                if store.loading { ProgressView() } else { Text("暂无任务") }
            }
            if !store.jobs.isEmpty {
                VStack(alignment: .leading, spacing: 3) {
                    Text("此电脑的维护任务").font(.footnote.weight(.medium))
                    if !computer.isEmpty { Text(verbatim: computer).font(.caption) }
                }.foregroundStyle(TalosPalette.muted).padding(.top, 12)
            }
            ForEach(store.jobs) { job in
                VStack(alignment: .leading, spacing: 8) {
                    let layout = typeSize.isAccessibilitySize
                        ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6))
                        : AnyLayout(HStackLayout(spacing: 12))
                    layout {
                        ActivityGlyph("brain", color: TalosPalette.blue, size: 42)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(verbatim: name(job)).font(.callout.weight(.medium))
                            Text(verbatim: job.schedule + " · " + job.zone)
                                .font(.footnote).foregroundStyle(TalosPalette.muted)
                        }.frame(maxWidth: .infinity, alignment: .leading)
                        Text(job.running ? "运行中" : job.paused ? "已暂停" : "已安排")
                            .font(.footnote).foregroundStyle(job.paused ? TalosPalette.muted : TalosPalette.green)
                    }.frame(minHeight: 68)
                    if let next = job.next { LabeledContent("下次执行") { Text(next, style: .relative) } }
                    if let last = job.last {
                        LabeledContent("最近执行") {
                            Text(last, format: .dateTime.month().day().hour().minute())
                            if let ok = job.succeeded { Text(ok ? "成功" : "失败") }
                        }
                    }
                    layout {
                        ForEach(job.actions, id: \.rawValue) { action in
                            Button(label(action)) { selection = Request(action: action, job: job) }
                                .buttonStyle(.borderless).frame(minHeight: 44)
                        }
                        if store.submitting { ProgressView() }
                    }
                    .disabled(store.loading || store.submitting)
                }
                .font(.footnote)
                .tint(TalosPalette.blue)
            }
        }
        .listRowBackground(TalosPalette.base)
        .listRowSeparator(.hidden)
        .disabled(!ready)
        .refreshable { if ready { await store.load() } }
        .task(id: ready) {
            if ready { await store.load() } else { selection = nil; submission?.cancel() }
        }
        .onDisappear { submission?.cancel() }
        .alert(item: $selection) { request in
            Alert(title: Text(label(request.action)),
                  message: Text(verbatim: computer + " · " + name(request.job)),
                  primaryButton: .default(Text("确认")) {
                    guard ready else { return }
                    submission = Task { await store.submit(request.action, for: request.job) }
                  }, secondaryButton: .cancel(Text("取消")))
        }
    }

    private func name(_ job: MaintenanceJob) -> String {
        switch job.id.kind {
        case "profileUsageRetention": talosLocalized("清理过期用量记录", locale: locale)
        case "dreamMemoryMaintenance": talosLocalized("整理长期记忆", locale: locale)
        default: job.name
        }
    }

    private func label(_ action: MaintenanceJob.Action) -> LocalizedStringKey {
        switch action {
        case .pause: return "暂停"
        case .resume: return "继续"
        case .runOnce: return "执行一次"
        }
    }
}
#endif
