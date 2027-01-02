# Release workflow

[Chinese](RELEASE_zh.md)

Talos owns version tags, canonical Release Notes, build checks, product artifacts,
container images, and GitHub Releases. Existing releases and download assets in
`apilots/talos-releases` remain available as historical archives; new releases do
not depend on that repository.

## Commit subjects

Non-merge commits use this form:

```text
<type>: <description>
<type>(<scope>): <description>
<type>!: <description>
<type>(<scope>)!: <description>
```

Allowed types are `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`,
`ci`, `chore`, `style`, `revert`, and `tool`. Git merge commits are exempt because
the commit hook detects them directly. Release version commits use exactly:

```text
chore(release): prepare v<version>
```

## Desktop update channels

Stable is the default under Settings → About → Updates. Publish fixes by advancing the
patch number. Historical numeric revisions such as `0.1.17-1` remain readable.
Nightly checks both channels and offers the highest newer version. Returning to
Stable waits for a newer stable release. Both channels share the same data
directory. A TUI sharing that directory must match the Desktop version.

[Desktop Nightly](../../.github/workflows/nightly.yml) checks the scheduled
`main` SHA daily at 02:17 Asia/Shanghai. A published Nightly for that commit
or date skips all builds. Drafts and failed runs do not count. During Stable
preparation a plain version also skips Nightly. Build checkouts replace
`0.1.25-SNAPSHOT` with e.g. `0.1.25-nightly.20261229`, leaving main untouched.
The GitHub prerelease tag is the exact version without a v prefix. It carries
the Desktop macOS ARM64 and Linux amd64/arm64 packages and a checksummed
asset manifest. It never moves GitHub Latest, Docker or R2 references.

Stable and Nightly share `scripts/generate-release-notes.sh`. Nightly groups
changes since the previous published Nightly and links to the full comparison
by commit SHA. After each successful publication,
a separate job keeps the 10 highest Nightly versions and deletes older
Nightly prereleases and their tags. Stable releases and drafts are excluded.

### Retry a Desktop Nightly

Use **Re-run failed jobs** or `gh run rerun <run-id> --failed` on the original
run. For a cancelled runner, use `gh run rerun --job <job-id>`. A new dispatch
starts a separate run. The version uses the original run creation date in
Asia/Shanghai, even after midnight. The original SHA stays pinned. Successful
platform artifacts remain available for 30 days within that run. If one expires
or is deleted, rerun its build job before publishing.

Publication checks the releases again. An advancing main is safe. A duplicate
SHA, an equal or higher Nightly version, or a commit that does not descend from
the latest published Nightly blocks publication. A published Stable release
with the same or a higher base version also closes that preview line.

## Prepare the formal version on main

For a regular release, prepare the formal version on `main`, cut the release
branch from that commit, publish and verify the release, then advance `main`
to the next snapshot.

1. Run `git fetch origin main --tags`. Set `previous_tag` to the previous published
   tag selected by the candidate workflow and `version` to the release number
   without the `v` prefix. Check the history of `origin/main` with
   `git merge-base --is-ancestor "$previous_tag" origin/main`. If this fails,
   inspect `git log --oneline "origin/main..$previous_tag"`. Reconcile any
   outstanding fixes and preserve the tagged commit in the history of `main`
   through a reviewed merge before continuing. Keep the original tag intact.
2. Land the formal version on `main` in one dedicated commit with the exact
   subject `chore(release): prepare v<version>`. Preserve that commit on the
   first-parent history. The version check compares its complete file list.
3. Fetch `origin/main` again. Verify the preparation commit is its tip, check
   out that exact commit and run `bash scripts/check-release-version.sh "$version"`.
   Create and push `release-<version>` at the same SHA. Perform stabilization,
   candidate checks and publication from this branch.

Version locations are the Rust workspace, TUI display, seven Web/Desktop/SDK
package manifests, App Server SDK default client metadata, and Docker example
and Compose image defaults. `scripts/check-release-version.sh` owns the exact
file list and validates both values and preparation history, including the local
workspace package versions in the committed `talos-rs/Cargo.lock`. After changing
workspace versions, run `cargo metadata --offline --format-version 1
--manifest-path talos-rs/Cargo.toml > /dev/null` to update those lock entries;
review that registry versions, sources and checksums remain unchanged. Include
the lockfile in the standalone version commit. Version-only lock changes skip
heavy PR/main jobs; dependency graph changes still trigger the affected checks.

Commit and review the lockfile with every dependency change. CI fetches the
committed graph with `cargo fetch --locked`; it never regenerates the graph.

Keep `main` at the formal version throughout stabilization and publication.
A successful source check or tag push alone does not start the next iteration.
If publication fails, follow the recovery instructions for the same candidate.

General release policy and automation changes land on `main` for future versions.

## Stabilize

Each push to `release-*` runs the full source gate once in `release-source.yml`.
Its visible stages cover contracts, Rust formatting/check/tests, frontend quality
and installer contracts. It does not build development product packages. Candidate
runs are isolated per branch; superseded candidates cancel, while publication runs
remain serialized. Release runner labels and Rust/Node/pnpm versions are fixed in
`.github/release-toolchain.env`; update them through reviewed PRs.

A successful candidate preserves its exact source SHA, run/attempt, preceding
published tag, Cargo.lock, toolchain fingerprint and standard generated Notes for
14 days. The tag workflow verifies and reuses that source gate and graph; it does
not rerun the source suite or resolve a new dependency graph. Missing, expired or
mismatched evidence fails explicitly. Rerun the candidate gate at the same source
when evidence is unavailable, then review its evidence before tagging. The
candidate must retain the exact committed lockfile; recording fails if source
checks changed it. Formal product builds and artifact checksum checks continue
to use that same validated graph.

The release branch accepts only bug fixes, including necessary regression tests
and corrections to release documentation or packaging. Use `fix` subjects after
the preparation commit; no features, unrelated refactors, or merges from advancing
`main`. Transfer individual fixes with cherry-pick when necessary. The version
commit need not be HEAD: the final tag points to the fully corrected release tip.
The shared validator rejects non-fix commits after preparation. Commit classification
is a guardrail; review must still ensure that a fix does not introduce a feature.

The candidate generates English Notes with the existing
`scripts/generate-release-notes.sh`, from the preceding published tag to the exact
candidate SHA. Keep its commit-type sections and standard content. The same bytes
become the local reviewed file, annotated tag and public Release body. Generic
upgrade instructions belong in deployment documentation.

```bash
./release.sh 0.1.10 --dry-run --yes
# Review output/release-notes/v0.1.10.md, then publish the same candidate.
./release.sh 0.1.10 --yes
```

The branch must be clean, synchronized and backed by a successful candidate gate.
`--notes <file>` is optional and must equal that candidate's generated Notes.
The script verifies release absence and candidate provenance before pushing the
annotated tag with verbatim text. Tag pre-push checks validate the annotation,
source commit and version without repeating branch source checks; the publisher
and tag workflow still require the successful exact-source candidate. It performs
no product build or local package
inspection. It never corrects tags or adds a publication recovery path.

Before the first publication from a repository, or after moving the publishing
repository, inspect **Manage Actions access** on existing GHCR packages and grant
the publishing repository **Write**. Registry login and package metadata reads do
not prove this permission; GitHub provides no equivalent Actions ACL read API.
Keep the workflow's normal GITHUB_TOKEN and avoid fake uploads or personal-token
workarounds. Check release immutability settings and finalize Notes before publish:
immutable release tags/assets are locked, even when only their annotation changes.

## One release gate

The `release.yml` workflow in `apilots/talos` runs this sequence when a `v*` tag
is pushed, or when a maintainer manually retries an existing tag:

1. Resolve the immutable tag to a SHA and validate version/history and annotation.
2. Verify the successful release-branch candidate for that exact SHA, run/attempt,
   Notes, lock and toolchain. Import its source evidence without repeating tests.
3. Build all products once across seven matrix jobs using the validated lock.
   Verify the build preserved that graph. Check the actual packages before upload;
   native acceptance checks and installs both TUI and Connections bundles through
   `TUI_INSTALL_PRODUCT_DIR`. No second development package is made for verification.
4. Download the same run's Linux AMD64 and ARM64 TUI and Connections products and run Debian 12 and Ubuntu 24.04 container
   installation through `release-install.yml`. The container has no Rust toolchain
   or build volume; missing products and failed installation block image publication
   and release publication.
5. Assemble Server and Connections images from the validated Linux Server
   package for each architecture. Each image uses its own binary and configuration
   template with the packaged Web UI. Only Server adds the TUI binary, Browser
   and diagnostic tools. Release builds use `PRODUCT_STAGE=packaged`.
6. Publish the multi-architecture manifests after all product and image gates pass;
   validate final installer assets and create the GitHub Release with exact tag Notes.
   Preserve Cargo.lock and source-validation.json as checksummed public assets;
   manifest.validation records the candidate run and lock hash. Optional R2 remains.

For the [hosted cutover](../../deploy/TALOS_CLOUD_DEPLOY.md#hosted-connections-cutover),
Talos Connections replaces the hosted Talos Server. Standalone Server remains
supported. Verify the published artifacts locally before approving deployment.

PR/main run lightweight installer shell/archive contracts only. Platform business
E2E remains in affected module gates. For an unpublished installation preflight,
dispatch `release-preflight.yml` with `source_ref`: it resolves one immutable SHA,
builds and installs the TUI and Connections on three native targets, then reuses each Linux
product for Debian 12 and Ubuntu container acceptance without publishing anything.

All release jobs use GitHub-hosted runners with bounded durations. There is no
skip-gate input, unvalidated-result fallback or automatic tag repair. To retry an
incomplete publication at its unchanged tag, dispatch a fresh workflow run:

```bash
gh workflow run release.yml --repo apilots/talos \
  -f tag=v0.1.10 -f publish_latest=true
```

A completed GitHub Release is rejected before builds; this is not a way to rebuild
an existing version. Local release automation edits require scoped contract and
workflow/configuration checks, not full local product rebuilds. When changing
packaging behavior, choose relevant checks for that behavior; CI retains the final
package and native installation gates. Docker configuration can be checked with
`docker buildx build --check` without building an image.

Every product archive and Desktop package carries the Talos `LICENSE`,
`NOTICE`, and `THIRD_PARTY_NOTICES`; Server images install them under
`/usr/share/licenses/talos`. The release job verifies package contents before
upload. The third-party notice identifies dependency license families and
versioned source locations, including MPL-covered source. The GitHub Release
also includes these files alongside checksums and product artifacts.

Publish consecutive versions serially, using `publish_latest=false` for older
versions. The workflow serializes release runs and prevents older versions from
moving latest backward relative to the current GitHub latest release. Local bug
fixes need only affected scenario checks; each exact-source candidate runs the
source suite once and formal publication reuses its validated result.
Before publishing any release, run the full local E2E suite against the release
candidate with `just e2e --model-mode live` and require every scenario to pass.
Record model usage, costs and failures in ignored `output/release-<version>/`.
After fixing a failure, rerun the affected scenarios with the same
`--model-mode live` (for example `just e2e --model-mode live --case <case> --rerun-of <initial-run-id>`)
and preserve the earlier results. An unavailable or unverified scenario blocks
release until it passes.

Linux TUI and Connections releases each publish one package per CPU architecture,
AMD64 and ARM64. They do not publish separate Ubuntu or glibc variants. The
minimum supported Linux userspace is Debian 12 equivalent: glibc 2.36, OpenSSL
3.0 ABI (`libssl.so.3` and `libcrypto.so.3`), and `libgcc_s.so.1`. AMD64 uses the
generic x86-64/SSE2 baseline; ARM64 uses ARMv8-A/NEON. Do not enable host-specific
CPU flags such as `target-cpu=native` or `-march=native` for published packages.
Optional accelerated routines must retain runtime feature detection.

Linux TUI and Connections packages are built and natively exercised in the pinned Debian 12
(bookworm) Rust container on both AMD64 and ARM64 hosted runners. Their cache
keys include that image so binaries from a newer host libc cannot be reused.
The same build environment is used by installation preflight. For each
architecture, independent minimal Debian 12 and Ubuntu 24.04 runtime containers
install those same products, without rebuilding it. Publication requires all four
architecture/runtime combinations, including sandbox probes and normal CLI
startup. The runtime containers have no Rust toolchain or build output volume. This keeps userspace compatibility independent of the hosted
runner's newer kernel and libc; other product targets retain their existing
runtime environments.

This is a general Linux TUI/CLI contract, not a Runta-specific package. Linux
sandboxing retains its existing system bubblewrap, namespace and seccomp
requirements and probes. Container OS coverage alone is not evidence of multiple
kernel versions: acceptance records the actual shared host kernel. Use native
local, GitHub CI and Runta execution evidence for release readiness, and do not
claim untested kernel versions from distribution names.

## Supported release targets

Publish Desktop for macOS Apple Silicon and Linux AMD64/ARM64 (AppImage and Debian package), Server WebUI for Linux
AMD64/ARM64, and TUI and Connections for Linux AMD64/ARM64 and macOS Apple Silicon. macOS Intel
builds and native installation CI are disabled.

Run `./build.sh desktop-linux` on each native Linux runner with zstd-capable
`dpkg-deb`. Each job builds one AppImage and one Debian package for its host.
Recommend the deb on Ubuntu systems that restrict unprivileged user namespaces.
An AppImage mounted under a temporary path cannot use the package's
executable-specific AppArmor policy and may abort before displaying a window.
Do not disable the Chromium sandbox to work around this restriction.

On stock Ubuntu 26.04.1 GNOME, install the local package with `sudo apt install ./Talos-Desktop-<version>-linux-<arch>.deb`
and launch Talos from the menu as a regular user. Check the renderer's
`NoNewPrivs: 1` and `Seccomp: 2` in `/proc/<pid>/status`. Confirm the Wayland
app ID and XWayland WM_CLASS match `talos-desktop`. Check the menu, pinned
launcher, running Dock item and Alt+Tab for one consistent icon. Upgrade with
the next package, then purge `talos-desktop` and verify the launcher, icon,
executable and `talos-desktop-deb` profile are gone and user data remains.

Final assembled-asset validation uses the tooling from the exact workflow commit
so its supported-target policy matches the build matrix. Product source, installer,
Notes and dependency provenance still come from the immutable release tag.

## Finish

Download public assets and check `checksums.txt` using `sha256sum --check` on Linux
or `shasum -a 256 -c` on macOS. Verify the release Notes match the annotated tag,
the manifest source SHA matches the immutable tag, and both `linux/amd64` and
`linux/arm64` image platforms are present. Verify latest references for the newest release.

After publication and public verification succeed, complete these steps in order.

1. Archive the exact tag Notes in `docs/releases/<tag>.md` without rewriting them.
2. Ensure the published tag is an ancestor of `main`. If stabilization added
   commits, merge the tagged history back into `main` without squashing it.
   Set `tag` to the published tag and verify with
   `git merge-base --is-ancestor "$tag" origin/main` after fetching.
3. For a regular release, change the development version and local lockfile
   entries in a separate `chore(release): start v<next-version> development`
   commit on `main`. Keep Docker defaults on the latest published image.
   Run `bash scripts/check-release-version.sh --metadata` on the new snapshot.

For example, prepare `0.1.21` on `main`, create `release-0.1.21` at that SHA,
publish and verify `v0.1.21`, then set `main` to `0.1.22-SNAPSHOT`.

Protocol/data upgrades also follow [Deployment](../../deploy/README.md#data-upgrades).

## Official contributor update notification

After `publish` has completed asset publication and verified the published release
notes, the `notify-official` job sends a `talos-release` repository dispatch to
`apilots/talos-official` with `client_payload.release_tag`. The website generates
a contributor-data/card PR for human review; notification never merges or deploys
that PR. Install the receiver from `apilots/talos-official#14` on the website's
`main` branch before relying on this notification.

Set the **Talos repository** Actions secret `TALOS_OFFICIAL_DISPATCH_TOKEN` to a
fine-grained token with access only to `apilots/talos-official` and **Contents:
write** (the repository-dispatch endpoint's required permission). The default
Talos `GITHUB_TOKEN` cannot write to another repository. Do not grant source
repository write, organization administration, or website deployment permissions.
Keep token rotation with the repository's other deployment credentials.

A missing token or rejected dispatch fails only the notification job; the already
published immutable release remains published. After fixing authorization, rerun
the failed notification job, or manually dispatch **Sync shipped contributor
credits** on the website with that release tag. Do not rebuild or overwrite the
release to retry notification. The website receiver is idempotent and preserves
an existing review PR. Follow its README for the review, translation and merge
workflow and its separate Cloudflare production build.
