# 为 Talos 做贡献

[English](CONTRIBUTING.md)

Talos 默认由 AI Coding Agent 实现代码。人提供产品目标、设计方向、决策和审查，
不要求人手工编写实现。人和 Agent 都可以贡献，但须遵守同一套仓库契约。

## 先把任务说清楚

新工作请使用 **Agent task** Issue 表单，说明目标、已确定的产品/设计决策、约束、
非目标和可观察的验收标准。也可以直接把任务交给 Agent，不必先开 Issue；但提示词或
计划里应包含相同信息。

人负责产品选择和审批边界。Agent 负责检查仓库、实现、相关文档与验证，并提交有证据的
交接说明。只有当未解决的歧义会改变公开行为、安全边界、数据或产品设计时才向人请求
决策；常规实现选择按仓库惯例处理。

[Development workflow](docs/development/DEVELOPMENT.md) · [Pull request template](.github/PULL_REQUEST_TEMPLATE.md)

## 合并后收尾

确认 PR 已合并后，删除其本地 worktree，包括忽略的计划、报告、截图、测试数据和构建产物；
删除对应本地、远端主题分支，并清理失效的 worktree 注册。不为已完成 PR 保留备份分支、stash、
复制的工作树或本地归档。保留无关或尚未合并的工作，核对清理结果后再报告任务完成。

## CI 与外部贡献

- Fork PR 的工作流必须先经维护者批准才运行。在 **Settings → Actions → General** 中，
  将 Fork 工作流审批设置为要求**所有外部贡献者**先获批准；只审批首次贡献者不满足此要求。
  这是仓库设置，无法只靠 workflow 文件强制实现。
- 公开 PR 工作流使用 `pull_request`、只读 `GITHUB_TOKEN`，且不访问仓库 Secrets。不要把
  Fork 代码放进有权限的 `pull_request_target` 工作流，也不要带 Secrets 执行它。
- 真实模型和搜索服务验收只能由维护者在 `main` 上手动触发。依赖私有 Cloud 服务源码的场景
  暂时作为本地验收，直到能用公开来源复现其 fixture。
- 不为公开依赖或当前仓库不再执行的跨仓库发布 dispatch 申请、复制或新增 PAT。只保留活跃
  工作流需要的凭据，例如 Release 工作流可选的 R2 发布凭据。

PR 检查应使用确定性用例，不依赖密钥。发版前在本地运行全量 E2E，包括依赖真实模型的场景。
若回归测试因待修问题停用且没有其他执行路径，请链接跟踪 issue。若是有意不在默认 CI 运行，注明现有测试入口或所需环境。

[CI change selection](.github/scripts/ci_impact.py)

## 审查标准

审查改动是否满足已确认的目标和契约，不以代码由谁敲出为标准。PR 应能清楚证明：改了什么、
为什么改、遵循了哪些决策、运行了哪些检查、哪些行为还未验证，以及是否仍需要人作决定。
本仓库默认由 Agent 实现，不要求提交通用的 AI 作者声明。
