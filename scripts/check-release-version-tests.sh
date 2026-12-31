#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
validator="${repo_root}/scripts/check-release-version.sh"
# Keep the selected interpreter when the fixture leaves the project directory.
python_bin="$(python3 -c 'import sys; print(sys.executable)')"
export PATH="$(dirname "${python_bin}"):${PATH}"
temp_dir="$(mktemp -d)"
trap 'rm -rf "${temp_dir}"' EXIT

git -C "${temp_dir}" init -q -b release-1.2.3
git -C "${temp_dir}" config user.name "Release Test"
git -C "${temp_dir}" config user.email "release-test@example.com"
git -C "${temp_dir}" -c core.hooksPath=/dev/null commit -q --allow-empty -m "chore: initialize"
cd "${temp_dir}"
python3 - <<'PY'
from pathlib import Path

files = {
    "talos-rs/Cargo.toml": '[workspace.package]\nversion = "1.2.3"\n',
    "talos-rs/Cargo.lock": 'version = 4\n[[package]]\nname = "talos-test"\nversion = "1.2.3"\n[[package]]\nname = "external"\nversion = "2.0.0"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n',
    "talos-rs/apps/tui/src/utils.rs": 'pub const APP_VERSION: &str = "v1.2.3";\n',
    "sdk/typescript/packages/app-server/src/stdio.ts": 'version: this.options.clientVersion ?? "1.2.3"\n',
    "deploy/docker/talos-server/.env.example": 'TALOS_SERVER_VERSION=v1.2.3\n',
    "deploy/docker/talos-server/docker-compose.yml": 'image: ghcr.io/apilots/talos-server:${TALOS_SERVER_VERSION:-v1.2.3}\n',
}
for package in ("talos-app", "talos-app/web", "talos-app/desktop", "sdk/typescript",
                "sdk/typescript/packages/core", "sdk/typescript/packages/browser", "sdk/typescript/packages/app-server"):
    files[f"{package}/package.json"] = '{"version":"1.2.3"}\n'
for name, text in files.items():
    path = Path(name)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
PY

git add .
git -c core.hooksPath=/dev/null commit -q -m "chore(release): prepare v1.2.3"
bash "${validator}" 1.2.3
printf 'repair\n' > bugfix
git add bugfix
git -c core.hooksPath=/dev/null commit -q -m "fix(release): repair chore(release): prepare v1.2.3 validation"
bash "${validator}" 1.2.3

expect_rejection() {
  local reason="$1"
  if bash "${validator}" 1.2.3 >validation.log 2>&1; then
    echo "Expected rejection: ${reason}" >&2
    exit 1
  fi
  grep -Fq "${reason}" validation.log
}

git -c core.hooksPath=/dev/null commit -q --allow-empty -m "feat: add feature"
expect_rejection "release stabilization only accepts fix commits"
git reset --hard -q HEAD^
for subject in 'fix(/): invalid scope' 'fix: '; do
  git -c core.hooksPath=/dev/null commit -q --allow-empty -m "${subject}"
  expect_rejection "release stabilization only accepts fix commits"
  git reset --hard -q HEAD^
done
printf '{"version":"1.2.4-SNAPSHOT"}\n' > talos-app/package.json
expect_rejection "expected '1.2.3'"
git restore talos-app/package.json
sed 's/version = "1.2.3"/version = "1.2.4"/' talos-rs/Cargo.lock > bad-lock
mv bad-lock talos-rs/Cargo.lock
expect_rejection "Cargo.lock talos-test version is '1.2.4', expected '1.2.3'"
git restore talos-rs/Cargo.lock
git reset --soft HEAD~2
git -c core.hooksPath=/dev/null commit -q -m "chore(release): prepare v1.2.3"
expect_rejection "version preparation commit must contain only"

# Only plain versions may be published through Stable.
for rejected in 1.2.3-1 1.2.3-nightly.20261229 1.2.3-SNAPSHOT; do
  if bash "${validator}" "${rejected}" >metadata.log 2>&1; then
    echo "Unexpected stable candidate: ${rejected}" >&2
    exit 1
  fi
  grep -Fq "expected a formal version" metadata.log
done

# Main closeout validates consistent snapshot metadata without release-only history.
git reset --hard -q
python3 - <<'PY_METADATA'
from pathlib import Path
for root in [Path("talos-app"), Path("talos-rs"), Path("sdk")]:
    for path in root.rglob("*"):
        if path.is_file():
            path.write_text(path.read_text().replace("1.2.3", "1.2.4-SNAPSHOT"))
PY_METADATA
bash "${validator}" --metadata
printf '{"version":"1.2.5-SNAPSHOT"}\n' > talos-app/package.json
if bash "${validator}" --metadata >metadata.log 2>&1; then
  echo "Expected mismatched snapshot metadata to fail" >&2
  exit 1
fi
grep -Fq "expected '1.2.4-SNAPSHOT'" metadata.log

echo "Release version lifecycle tests passed."
