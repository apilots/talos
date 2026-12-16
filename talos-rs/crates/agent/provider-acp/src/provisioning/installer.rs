use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use talos_fs::{find_executable_in_env, std_fs, FileSystem};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{Adapter, Reason};

impl Adapter {
    /// Best effort. The Worker owns scheduling, retries and cancellation.
    pub async fn ensure(&self, home: &Path) {
        self.install(home, &BTreeMap::new()).await;
    }

    pub(super) async fn install(&self, home: &Path, env: &BTreeMap<String, String>) {
        let package = self.package;
        let version = self.version;
        match self.discover(home, env) {
            None | Some(Reason::MissingCli | Reason::NotBundled) => return,
            Some(Reason::MissingAdapter) => {}
            Some(reason) => {
                tracing::warn!(package, version, ?reason, "Skipping ACP installation");
                return;
            }
        }
        let Some(npm) = find_executable_in_env("npm".as_ref(), env) else {
            return;
        };
        if let Err(reason) = self.install_locked(home, env, &npm).await {
            tracing::warn!(package, version, reason, "ACP installation failed");
        }
    }

    async fn install_locked(
        &self,
        home: &Path,
        env: &BTreeMap<String, String>,
        npm: &Path,
    ) -> Result<(), &'static str> {
        let package = self.package;
        let version = self.version;
        let dest = self.directory(home);
        let Some(_lock) = std_fs()
            .try_file_lock(&dest.with_file_name("install.lock"))
            .map_err(|_| "lock")?
        else {
            tracing::debug!(
                package,
                version,
                "Another Worker is installing the ACP adapter"
            );
            return Ok(());
        };
        if self.discover(home, env) != Some(Reason::MissingAdapter) {
            return Ok(());
        }
        let stage = tempfile::Builder::new()
            .prefix(".install-")
            .tempdir_in(dest.parent().ok_or("path")?)
            .map_err(|_| "staging")?;
        tracing::info!(package, version, "Installing ACP adapter");
        let mut child = Command::new(npm)
            .current_dir(stage.path())
            .env_clear()
            .envs(
                [
                    "PATH",
                    "HOME",
                    "USERPROFILE",
                    "SYSTEMROOT",
                    "TEMP",
                    "TMP",
                    "TMPDIR",
                    "HTTPS_PROXY",
                    "HTTP_PROXY",
                    "NO_PROXY",
                    "http_proxy",
                    "https_proxy",
                    "no_proxy",
                    "npm_config_registry",
                    "NPM_CONFIG_REGISTRY",
                    "npm_config_proxy",
                    "npm_config_https_proxy",
                    "NPM_CONFIG_PROXY",
                    "NPM_CONFIG_HTTPS_PROXY",
                    "APPDATA",
                    "LOCALAPPDATA",
                    "COMSPEC",
                    "PATHEXT",
                    "NODE_EXTRA_CA_CERTS",
                ]
                .into_iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (k, v))),
            )
            .envs(env)
            .args([
                "install",
                "--prefix",
                ".",
                "--global=false",
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                "--no-save",
                "--package-lock=false",
                "--engine-strict",
                "--fetch-retries=1",
            ])
            .arg(format!("{package}@{version}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "spawn")?;
        let mut stderr = child.stderr.take().ok_or("stderr")?;
        let mut prefix = Vec::new();
        // Keep a bounded prefix and drain the pipe so verbose npm failures cannot block exit.
        let drain = async {
            (&mut stderr).take(8192).read_to_end(&mut prefix).await?;
            tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await
        };
        let (status, _) = tokio::time::timeout(Duration::from_secs(120), async {
            tokio::try_join!(child.wait(), drain)
        })
        .await
        .map_err(|_| "timeout")?
        .map_err(|_| "wait")?;
        if !status.success() {
            tracing::warn!(
                package,
                version,
                code = status.code(),
                npm_code = npm_error_code(&prefix),
                "npm install failed"
            );
            return Ok(());
        }
        if !self.cached(stage.path()) {
            return Err("missing executable");
        }
        // Only replace an incomplete cache for this exact version.
        if dest.exists() {
            let old =
                tempfile::tempdir_in(dest.parent().ok_or("path")?).map_err(|_| "quarantine")?;
            std::fs::rename(&dest, old.path().join("incomplete")).map_err(|_| "quarantine")?;
        }
        std::fs::rename(stage.path(), &dest).map_err(|_| "publish")?;
        tracing::info!(package, version, "Installed ACP adapter");
        Ok(())
    }
}

// npm diagnostics can contain credentials, registry URLs and local paths.
pub(super) fn npm_error_code(stderr: &[u8]) -> &str {
    std::str::from_utf8(stderr)
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let code = line
                    .strip_prefix("npm error code ")
                    .or_else(|| line.strip_prefix("npm ERR! code "))?;
                (code.starts_with('E')
                    && code.len() <= 40
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
                .then_some(code)
            })
        })
        .unwrap_or("unknown")
}
