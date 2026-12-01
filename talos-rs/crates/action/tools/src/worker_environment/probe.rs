use std::collections::BTreeMap;
use std::ffi::{CStr, OsStr, OsString};
use std::mem::MaybeUninit;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use talos_tools_sandbox::{filter_inherited_tool_environment, ToolProcessTerminationTarget};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{is_executable, ToolEnvironmentConfig, WorkerToolEnvironment};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT: u64 = 256 * 1024;
const FRAME: &[u8] = b"\0talos-worker-environment\0";
const END_FRAME: &[u8] = b"\0talos-worker-environment-end\0";
const CAPTURE: &str = r#"\command printf '\000talos-worker-environment\000'
/usr/bin/env -0
\command printf '\000talos-worker-environment-end\000'"#;
const ZSH_CAPTURE: &str = r#"\builtin printf '\000talos-worker-environment\000'
/usr/bin/env -0
\builtin printf '\000talos-worker-environment-end\000'"#;
const BASH_CAPTURE: &str = r#"if [ -z "${BASH_ENV-}" ] && [ -r "$HOME/.bashrc" ]; then
  . "$HOME/.bashrc"
fi
\command printf '\000talos-worker-environment\000'
/usr/bin/env -0
\command printf '\000talos-worker-environment-end\000'"#;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unavailable {
    Account,
    UnsupportedShell,
    Launch,
    Capture,
    OutputLimit,
    Timeout,
    ShellExit,
    InvalidEnvironment,
}

struct Account {
    home: PathBuf,
    shell: PathBuf,
    name: OsString,
}

pub(super) async fn discover_environment(
    inherited: Option<&OsStr>,
    workspace_root: &Path,
) -> Result<BTreeMap<String, String>, Unavailable> {
    let account = tokio::time::timeout(TIMEOUT, tokio::task::spawn_blocking(worker_account))
        .await
        .map_err(|_| Unavailable::Timeout)?
        .map_err(|_| Unavailable::Account)??;
    let (mode, script) = shell_probe(&account.shell).ok_or(Unavailable::UnsupportedShell)?;
    if !account.shell.is_absolute() || !is_executable(&account.shell) || !account.home.is_absolute()
    {
        return Err(Unavailable::Account);
    }
    let inherited = WorkerToolEnvironment::assemble(&[], None, inherited);
    let mut command = Command::new(&account.shell);
    command
        .args([mode, script])
        .current_dir("/")
        .env_clear()
        .envs(filter_inherited_tool_environment(
            std::env::vars_os().filter_map(|(key, value)| {
                Some((key.into_string().ok()?, value.into_string().ok()?))
            }),
        ))
        .env("HOME", account.home)
        .env("SHELL", &account.shell)
        .env("USER", &account.name)
        .env("LOGNAME", &account.name)
        .env("PATH", inherited.search_path(&[workspace_root]).as_str())
        .env("TERM", "dumb");
    capture(command, TIMEOUT).await
}

fn shell_probe(shell: &Path) -> Option<(&'static str, &'static str)> {
    match shell.file_name()?.as_encoded_bytes() {
        // zsh profiles commonly set PATH in .zshrc. Bash enables job control
        // for interactive shells even without a TTY; keep its probe a login
        // shell without interactive job control so jobs stay in our group.
        b"zsh" => Some(("-ilc", ZSH_CAPTURE)),
        b"bash" => Some(("-lc", BASH_CAPTURE)),
        b"sh" | b"dash" => Some(("-lc", CAPTURE)),
        _ => None,
    }
}

fn worker_account() -> Result<Account, Unavailable> {
    let mut pwd = MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buf = vec![0_u8; 64 * 1024];
    // SAFETY: The result and buffer remain live while getpwuid_r writes them
    // and while the returned account strings are copied below.
    let status = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() {
        return Err(Unavailable::Account);
    }
    // SAFETY: A successful non-null result points to the initialized record;
    // its non-null string fields point to NUL-terminated data in `buf`.
    unsafe {
        let pwd = pwd.assume_init();
        if pwd.pw_dir.is_null() || pwd.pw_shell.is_null() || pwd.pw_name.is_null() {
            return Err(Unavailable::Account);
        }
        let copy = |ptr| OsString::from_vec(CStr::from_ptr(ptr).to_bytes().to_vec());
        Ok(Account {
            home: copy(pwd.pw_dir).into(),
            shell: copy(pwd.pw_shell).into(),
            name: copy(pwd.pw_name),
        })
    }
}

struct ProbeProcessGroup(ToolProcessTerminationTarget);

impl Drop for ProbeProcessGroup {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

async fn capture(
    mut command: Command,
    timeout: Duration,
) -> Result<BTreeMap<String, String>, Unavailable> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // SAFETY: before exec the child calls only async-signal-safe setsid and,
    // on failure, reads errno. The new session has no controlling terminal;
    // its initial process group ID equals the child PID.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|_| Unavailable::Launch)?;
    let pid = child.id().ok_or(Unavailable::Launch)?;
    let group = ProbeProcessGroup(ToolProcessTerminationTarget::ProcessGroup(pid));
    let stdout = child.stdout.take().ok_or(Unavailable::Capture)?;
    let result = tokio::time::timeout(timeout, async {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Unavailable::Capture)?;
        if bytes.len() as u64 > MAX_OUTPUT {
            return Err(Unavailable::OutputLimit);
        }
        if !child
            .wait()
            .await
            .map_err(|_| Unavailable::Capture)?
            .success()
        {
            return Err(Unavailable::ShellExit);
        }
        parse_environment(&bytes)
    })
    .await;
    drop(group);
    if !matches!(result, Ok(Ok(_))) {
        // Reap promptly when possible; Tokio retains responsibility for orphaned
        // children if the kernel does not return from wait in this interval.
        let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
    }
    result.map_err(|_| Unavailable::Timeout)?
}

fn parse_environment(bytes: &[u8]) -> Result<BTreeMap<String, String>, Unavailable> {
    let mut frames = bytes
        .windows(FRAME.len())
        .enumerate()
        .filter_map(|(index, window)| (window == FRAME).then_some(index + FRAME.len()));
    let start = frames.next().ok_or(Unavailable::InvalidEnvironment)?;
    if frames.next().is_some() {
        return Err(Unavailable::InvalidEnvironment);
    }
    let mut endings = bytes[start..]
        .windows(END_FRAME.len())
        .enumerate()
        .filter_map(|(index, window)| (window == END_FRAME).then_some(start + index));
    let end = endings.next().ok_or(Unavailable::InvalidEnvironment)?;
    if endings.next().is_some() {
        return Err(Unavailable::InvalidEnvironment);
    }
    let mut variables = BTreeMap::new();
    let payload = bytes[start..end]
        .strip_suffix(&[0])
        .ok_or(Unavailable::InvalidEnvironment)?;
    for record in payload.split(|byte| *byte == 0) {
        let separator = record
            .iter()
            .position(|byte| *byte == b'=')
            .ok_or(Unavailable::InvalidEnvironment)?;
        let Ok(key) = std::str::from_utf8(&record[..separator]) else {
            continue;
        };
        let value = &record[separator + 1..];
        let value = if key == "PATH" {
            let entries = std::env::split_paths(OsStr::from_bytes(value))
                .filter(|entry| ToolEnvironmentConfig::is_valid_path_entry(entry));
            std::env::join_paths(entries)
                .map_err(|_| Unavailable::InvalidEnvironment)?
                .into_string()
                .map_err(|_| Unavailable::InvalidEnvironment)?
        } else {
            let Ok(value) = std::str::from_utf8(value) else {
                continue;
            };
            value.to_owned()
        };
        if key.is_empty() || variables.insert(key.to_owned(), value).is_some() {
            return Err(Unavailable::InvalidEnvironment);
        }
    }
    let path = variables
        .get("PATH")
        .ok_or(Unavailable::InvalidEnvironment)?;
    if !std::env::split_paths(path).any(|entry| ToolEnvironmentConfig::is_valid_path_entry(&entry))
    {
        return Err(Unavailable::InvalidEnvironment);
    }
    // Process identity and working-directory state belong to each new child.
    for key in ["PWD", "OLDPWD", "SHLVL", "_"] {
        variables.remove(key);
    }
    Ok(filter_inherited_tool_environment(variables))
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
