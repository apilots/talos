#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
generator="${repo_root}/scripts/generate-release-notes.sh"
temp_dir="$(mktemp -d)"
trap 'rm -rf "${temp_dir}"' EXIT

git -C "${temp_dir}" init -q -b main
git -C "${temp_dir}" config user.name "Release Test"
git -C "${temp_dir}" config user.email "release-test@example.com"

commit_subject() {
  local subject="$1"
  printf '%s\n' "${subject}" >> "${temp_dir}/changes"
  git -C "${temp_dir}" add changes
  git -C "${temp_dir}" commit -q -m "${subject}"
}

commit_subject "chore: initialize repository"
git -C "${temp_dir}" tag v0.1.6

subjects=(
  "feat(api): add release endpoint"
  "fix: reject invalid version"
  "perf(store): reduce release lookup time"
  "refactor(agent): separate release policy"
  "docs: document releases"
  "test(e2e): verify release workflow"
  "build(desktop): package application"
  "ci(release): dispatch artifacts"
  "chore(ci): maintain legacy CI"
  "chore: update dependencies"
  "style(web): format release page"
  "revert: restore release behavior"
  "tool(release): add notes generator"
  "Legacy release note"
  "chore(release): prepare v0.1.7"
  "chore(release): start v0.1.8 development"
)
for subject in "${subjects[@]}"; do
  commit_subject "${subject}"
done

git -C "${temp_dir}" switch -q -c release-test-topic
commit_subject "feat(topic): include merged feature once"
git -C "${temp_dir}" switch -q main
git -C "${temp_dir}" merge -q --no-ff release-test-topic -m "Merge pull request #1"

notes="${temp_dir}/release-notes.md"
(
  cd "${temp_dir}"
  "${generator}" v0.1.7 --from v0.1.6 --output "${notes}"
)

expected_sections=(
  "## New Features"
  "## Bug Fixes"
  "## Performance"
  "## Improvements"
  "## Documentation"
  "## Build and CI"
  "## Tests"
  "## Tooling"
  "## Maintenance"
  "## Reverts"
  "## Other Changes"
  "## Full Changelog"
)
for section in "${expected_sections[@]}"; do
  grep -Fqx "${section}" "${notes}"
done

grep -Fqx -- "- **api:** add release endpoint" "${notes}"
grep -Fqx -- "- Legacy release note" "${notes}"
grep -Fqx -- "- **ci:** maintain legacy CI" "${notes}"
[[ "$(grep -Fc "include merged feature once" "${notes}")" == "1" ]]
if grep -Fq "Merge pull request" "${notes}"; then exit 1; fi
if grep -Fq "prepare v0.1.7" "${notes}"; then exit 1; fi
if grep -Fq "start v0.1.8 development" "${notes}"; then exit 1; fi
grep -Fqx '[v0.1.6...v0.1.7](https://github.com/apilots/talos/compare/v0.1.6...v0.1.7)' "${notes}"

git -C "${temp_dir}" tag v0.1.7
commit_subject "fix(store): repair startup"
commit_subject "chore(release): prepare v0.1.7-1"
(
  cd "${temp_dir}"
  "${generator}" 0.1.7-1 --from v0.1.7 --output "${notes}"
)
grep -Fqx '# Talos v0.1.7-1' "${notes}"
grep -Fqx -- '- **store:** repair startup' "${notes}"
if grep -Fq 'prepare v0.1.7-1' "${notes}"; then exit 1; fi

previous="0.1.8-nightly.20261228"
nightly="0.1.8-nightly.20261229"
git -C "${temp_dir}" tag "${previous}"
base="$(git -C "${temp_dir}" rev-parse HEAD)"
commit_subject "feat(ui): add panel (#123)"
commit_subject "perf: speed up startup"
pinned="$(git -C "${temp_dir}" rev-parse HEAD)"
commit_subject "fix: later change"
(
  cd "${temp_dir}"
  "${generator}" "${nightly}" --from "${previous}" --to "${pinned}" --output "${notes}"
  "${generator}" 0.1.8 --from "${previous}" --to "${pinned}" --output stable.md
  # Both channels use identical sections between their title and comparison.
  sed '1d;$d' stable.md > stable-sections
  sed '1d;$d' "${notes}" | diff -u stable-sections -
)
grep -Fqx "# Talos ${nightly}" "${notes}"
grep -Fqx -- '- **ui:** add panel (#123)' "${notes}"
grep -Fqx '## Performance' "${notes}"
grep -Fqx "[${previous}...${nightly}](https://github.com/apilots/talos/compare/${base}...${pinned})" "${notes}"
if grep -Fq 'later change' "${notes}"; then exit 1; fi

(
  cd "${temp_dir}"
  # A long UTF-8 subject must not split a line or leave an empty section.
  printf 'docs: ' > message
  printf '界%.0s' {1..21000} >> message
  git commit -q --allow-empty -F message
  commit_subject "fix: short entry"
  "${generator}" "${nightly}" --from "${previous}" --output "${notes}"
)
grep -Fqx -- '- short entry' "${notes}"
grep -Fqx 'More changes are available in the full changelog.' "${notes}"
grep -Fqx '## Full Changelog' "${notes}"
if grep -Fq '## Documentation' "${notes}"; then exit 1; fi
