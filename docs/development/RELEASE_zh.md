# 发布流程

[English](RELEASE.md)

Talos 负责版本 tag、唯一的 Release Notes、准出检查、产品制品、容器镜像和 GitHub
Release。`apilots/talos-releases` 中已经发布的版本和下载制品继续作为历史归档保留；
后续发布不再依赖该仓库。

## 提交信息

非 merge commit 必须使用以下格式：

```text
<type>: <description>
<type>(<scope>): <description>
<type>!: <description>
<type>(<scope>)!: <description>
```

允许的类型为 `feat`、`fix`、`perf`、`refactor`、`docs`、`test`、`build`、
`ci`、`chore`、`style`、`revert` 和 `tool`。Git merge commit 由 commit hook
直接识别并豁免。正式版本号提交固定使用：

```text
chore(release): prepare v<version>
```

## 桌面端更新渠道

在「设置 → 关于 → 更新」中，默认渠道为 Stable。发布修复时递增补丁版本号，历史版本如 `0.1.17-1`
仍可识别。选择 Nightly 后会从两个渠道中选取高于当前版本的最新版。切回 Stable
后等待更新的正式版，不降级。两个渠道共用数据目录，共用该目录的 TUI 需要与桌面端版本一致。

[Desktop Nightly](../../.github/workflows/nightly.yml) 每天北京时间 02:17 检查
`main`。同一提交或当天已有 Nightly 发布时跳过构建，草稿和失败记录不计入。
正式版准备期也跳过。仅在构建目录中将 `0.1.25-SNAPSHOT` 替换为
`0.1.25-nightly.20261229` 这样的日期版本。GitHub 预发布标签直接使用完整版本号，
不带 v 前缀。预发布包含 macOS ARM64、Linux amd64/arm64 桌面安装包和校验清单，
不更新 GitHub Latest、Docker 和 R2。

Stable 和 Nightly 共用 `scripts/generate-release-notes.sh`。
每次 Nightly 会按类别列出自上一版已发布 Nightly 以来的变更，并用提交 SHA
链接到完整对比。每次发布成功后，独立任务按版本号保留最新的 10 个 Nightly，
删除更早的 Nightly 预发布版及对应标签。Stable 和草稿不参与清理。

### 重试桌面端 Nightly

在原运行中选择 **Re-run failed jobs** 或执行 `gh run rerun <run-id> --failed`。
运行器被取消时可用 `gh run rerun --job <job-id>` 单独重试。重新手动触发会创建独立运行。
重试沿用原始 SHA 和首次创建运行时的北京时间日期，跨日也不变。
同一次运行中成功的平台制品保留 30 天。制品过期或被删除后，需重新运行对应平台的构建任务。

发布前再次核对已发布版本。`main` 新增提交不影响重试。若同一 SHA 已发布、
已有相同或更高的 Nightly 版本，或本次提交不是最新 Nightly 提交的后代，则阻止发布。
相同或更高基础版本的 Stable 已发布时，也会阻止补发旧 Nightly。

## 在 main 上准备正式版本

常规发版先在 `main` 上提交正式版本号，从该提交切出发布分支。发布成功并完成公开验证后，
`main` 再进入下一轮开发。

1. 运行 `git fetch origin main --tags`。将 `previous_tag` 设为候选流程选取的上一个已发布标签，
   将 `version` 设为去掉 `v` 前缀的本次版本号。用 `git merge-base --is-ancestor "$previous_tag" origin/main`
   确认上一个标签在主线历史中。如果检查失败，用
   `git log --oneline "origin/main..$previous_tag"` 核对遗漏的提交。经审查后将对应历史合回
   `main`，确保发布修复已同步、原标签提交可追溯，再继续发版。保持原标签不变。
2. 在 `main` 上用独立提交 `chore(release): prepare v<version>` 切换全部正式版本号。
   保留准确的提交标题，并确保该提交在 `main` 的第一父链上。版本检查会核对完整文件清单。
3. 再次拉取 `origin/main`，确认其顶端就是该准备提交。在该提交上运行
   `bash scripts/check-release-version.sh "$version"`，通过后从同一 SHA 创建并推送
   `release-<version>`。后续稳定修复、候选验证和发布都在该分支进行。

版本位置包括 Rust workspace、TUI 展示、七个 Web/Desktop/SDK package、App Server SDK
默认客户端版本及 Docker 示例与 Compose 镜像默认值。精确清单、版本和准备提交历史
统一由 `scripts/check-release-version.sh` 校验，包括已提交的 `talos-rs/Cargo.lock`
内本地 workspace 包版本。修改 workspace 版本后，运行
`cargo metadata --offline --format-version 1 --manifest-path talos-rs/Cargo.toml > /dev/null`
更新相应锁文件条目，审阅 registry 版本、来源及校验和均未改变；锁文件纳入独立版本提交。
只有本地包版本变化时跳过 PR/main 重型任务，真实依赖图变化仍触发对应检查。

依赖修改必须一起提交并审阅锁文件。CI 使用 `cargo fetch --locked` 获取已提交依赖图，
不重新生成依赖图。

稳定和发布期间，`main` 保持正式版本号。源码门禁通过或推送标签后仍需等待发布结果。
如果发布失败，按原候选的恢复流程处理，暂不切换开发版本。

通用发布规范与自动化调整提交到 main。

## 稳定阶段只修 bug

每次推送 `release-*` 分支，通过 `release-source.yml` 分阶段执行一次源码门禁：契约、Rust 格式/检查/测试、前端质量和安装器契约。源码门禁不生成开发版产品包。候选按分支隔离，更新后取消旧候选；正式发布仍串行执行。发布 runner 使用固定系统标签，Rust/Node/pnpm 版本统一放在 `.github/release-toolchain.env`，升级通过独立 PR 审核。

成功候选保留精确 SHA、run/attempt、前一已发布 tag、Cargo.lock、工具链指纹和标准生成的 Notes，保留期 14 天。标签流程验证并复用该源码门禁和依赖图，不重复执行源码套件或重新解析依赖。缺失、过期或不匹配时明确失败；先对同一源码重跑候选门禁，审阅证据，再创建标签。候选锁文件必须与已提交源码完全一致，源码检查若改动锁文件则拒绝记录；正式构建和制品校验继续复用同一份已验证依赖图。

release 分支只接受 bug 修复，以及修复所需的回归测试、发布文档或打包纠错。
准备提交之后统一使用 `fix` 提交；不增加特性、不做无关重构，也不将持续开发中的
main 整体合入。需要共享修复时 cherry-pick 对应提交。

版本准备提交不必是 HEAD，最终 tag 指向包含全部修复的 release 分支末端。
共享校验器拒绝准备提交之后的非 fix 提交；提交分类只是守卫，review 仍须判断内容
是否偷偷引入新特性。

候选阶段通过现有 `scripts/generate-release-notes.sh`，从前一已发布 tag 到精确候选 SHA 生成英文 Notes。保持脚本的提交分类和标准内容；本地审阅文件、tag 注释和公开 Release 正文使用相同字节。通用升级说明见部署文档。

```bash
./release.sh 0.1.10 --dry-run --yes
# 审阅 output/release-notes/v0.1.10.md，再发布同一候选。
./release.sh 0.1.10 --yes
```

工作区必须干净、分支与远端同步，候选源码门禁成功。可选的 `--notes <file>` 必须与候选生成内容一致。脚本在创建标签前验证 Release 尚不存在及候选来源，使用 verbatim 注释。标签 pre-push 核对注释、源码 commit 与版本，不重复分支源码检查；发布脚本及标签 CI 仍强制核验精确源码候选。不构建产品或本地检查包，不自动修正标签或加入补救分支。

首次从一个仓库发布，或迁移发布仓库时，检查已有 GHCR 包的 **Manage Actions access**，确认发布仓库具备 **Write**。登录成功及读取包信息都不能证明此权限；GitHub 没有对应 Actions ACL 的只读 API。使用正常 GITHUB_TOKEN，不假上传、不用个人 Token 补救。发布前确认 immutable release 设置并审阅最终 Notes；正式发布后关联标签和制品锁定，标签注释同样不能修改。

## 统一准出与发包

`apilots/talos` 中的 `release.yml` 在推送 `v*` tag 时执行以下流程，也支持维护者手动重跑：

1. 将不可变 tag 解析为精确 SHA，校验正式版本、提交历史及注释。
2. 核验该 SHA 的成功候选、run/attempt、Notes、锁文件和工具链，导入已验证结果，不重复跑源码套件。
3. 使用已验证锁文件，用七个矩阵任务各构建一次正式产品，核验构建未改变依赖图。上传前校验实际包；TUI 和 Connections 原生验收通过 `TUI_INSTALL_PRODUCT_DIR` 检查并安装同一份包，不为检查另打开发包。
4. `release-install.yml` 下载同次运行的 Linux AMD64 和 ARM64 的 TUI 和 Connections 包，在 Debian 12 和 Ubuntu 24.04 容器中安装验收。容器不含 Rust 工具链、不创建编译卷；缺包或安装失败阻断镜像和 Release 发布。
5. 各架构的 Server 运行时镜像复用已验证 Linux Server 包内的程序、launcher 和 WebUI，`PRODUCT_STAGE=packaged` 选择正常发布输入；本地源码镜像仍默认使用 `source` 阶段。镜像上传前保留运行时依赖、版本、launcher 和许可探测。
6. 所有产品及镜像门禁成功后发布多架构清单，验证最终安装器制品，创建 GitHub Release，正文使用精确 tag Notes。将 Cargo.lock 和 source-validation.json 作为带校验和的公开资产保存，manifest.validation 记录候选 run 和锁文件摘要；保留可选 R2 上传。

PR/main 仅运行轻量安装 shell/归档契约；平台业务 E2E 仍由相关模块门禁执行。手动运行
`release-preflight.yml` 并提供 `source_ref`，会解析为同一不可变 SHA，构建并安装三个原生
TUI 和 Connections 目标，再复用本次 Linux AMD64 和 ARM64 产品进行容器验收，全程不发布。

所有 job 使用 GitHub-hosted runner 并设置超时；不提供跳过门禁、未验证结果回退或自动修标签。未完成发布可在同一源码标签上新建一次工作流运行：

```bash
gh workflow run release.yml --repo apilots/talos \
  -f tag=v0.1.10 -f publish_latest=true
```

已存在正式 Release 时，在构建前拒绝执行，不能借此重出旧版。发布自动化修改只需针对性的契约和工作流/配置检查，不要求本地重建整套产品；打包行为变更选择对应验证，CI 保留正式包内容和原生安装门禁。Docker 配置可以用 `docker buildx build --check` 检查，不生成镜像。

每个产品归档和 Desktop 安装包都携带 Talos `LICENSE` 与 `NOTICE`；Server
镜像将三份许可文件安装到 `/usr/share/licenses/talos`。其中 `THIRD_PARTY_NOTICES`
列出第三方依赖的许可类别和固定版本源码位置，包括 MPL 组件的源码。Release job 在上传前
检查各平台制品内容，GitHub Release 也并列提供这些文件及校验和、产品制品。

连续发布时先完成旧版，旧版使用 `publish_latest=false`，最新版使用 true。工作流串行执行，
并以当前 GitHub latest 版本为基准，阻止旧版倒退 latest。日常小修仅验证受影响场景；精确候选执行一次完整源码检查，正式发布复用已验证结果。每次发布前必须针对发布候选执行完整本地 E2E，所有场景通过后才能发布。将模型用量、费用和失败证据记录到忽略目录 `output/release-<version>/`；修复后仅复跑受影响场景并保留之前的结果。未执行或未验证的场景通过前阻止发布。

## 支持的发布平台

Desktop 发布 macOS Apple Silicon 和 Linux AMD64/ARM64（每种 Linux 架构均提供 AppImage 和 deb）。Server WebUI 发布 Linux
AMD64/ARM64；TUI 和 Connections 发布 Linux AMD64/ARM64 和 macOS Apple Silicon。
macOS Intel 构建与原生安装 CI 已停用。

最终组装产物使用与工作流相同提交的校验工具，保持支持平台策略与构建矩阵一致。
产品源码、公开安装脚本、Notes 与依赖溯源仍取自不可变的 release tag。

## 发布后收尾

下载公开资产，Linux 使用 `sha256sum --check checksums.txt`，macOS 使用
`shasum -a 256 -c checksums.txt`。验证 Release Notes 与 annotated tag 一致、manifest
源码 SHA 对应不可变 tag、镜像包含 `linux/amd64` 与 `linux/arm64`，最新版本还要验证 latest 引用。

发布成功并完成公开验证后，按以下顺序收尾。

1. 将标签中的 Release Notes 原样归档到 `docs/releases/<tag>.md`。
2. 确保已发布标签在 `main` 的历史中。若稳定阶段有新增修复，合回标签对应的提交历史，
   保留原始提交，避免压缩合并。将 `tag` 设为已发布标签，拉取远端更新后用
   `git merge-base --is-ancestor "$tag" origin/main` 验证。
3. 常规版本发布后，在 `main` 上用独立提交 `chore(release): start v<next-version> development`
   更新开发版本号和锁文件中的本地包版本。Docker 默认值继续指向已发布的最新正式镜像。
   在新开发版本上运行 `bash scripts/check-release-version.sh --metadata`。

例如，先在 `main` 上提交 `0.1.21`，从同一 SHA 创建 `release-0.1.21`。
成功发布并验证 `v0.1.21` 后，再将 `main` 切到 `0.1.22-SNAPSHOT`。

协议和数据升级还需执行
[部署文档](../../deploy/README.md#data-upgrades)中的流程。
