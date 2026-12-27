//! Dedicated Pi ACP host for a board-only Turn. No checkout, operator profile or pooled connection.
use std::fs;
use std::io;
use std::num::NonZeroU16;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{kill_process_group, Pid, Signal};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway::SwarmRoleSocket;
use talos_service::swarm::SwarmTurn;
use talos_types::{swarm::ROLE_SOCKET_ENV, AgentProviderKind};
use tokio::process::{Child, Command};

// Signal only the group created by this launch, while its leader is unreaped.
// Dropping the future must close the role channel and terminate the adapter.
struct Adapter(Child);

impl Adapter {
    fn terminate(&self) -> io::Result<()> {
        if let Some(id) = self.0.id().and_then(|id| Pid::from_raw(id as i32)) {
            match kill_process_group(id, Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => (),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

fn unavailable(error: io::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ProviderUnavailable,
        "Cannot isolate the Pi ACP process.",
        error,
    )
}

/// Only the host may supply the installed Talos executable and a dedicated local
/// OpenAI-compatible model endpoint. No endpoint or credentials come from the role.
pub async fn run(
    turn: SwarmTurn,
    cli: &Path,
    model_port: NonZeroU16,
    model: &str,
    prompt: String,
) -> TalosResult<String> {
    turn.verify_provider(AgentProviderKind::Pi).await?;
    if model.trim().is_empty() {
        return Err(TalosError::authorization_denied());
    }
    let directory = tempfile::tempdir().map_err(unavailable)?;
    let root = directory.path().canonicalize().map_err(unavailable)?;
    let socket = SwarmRoleSocket::bind().map_err(unavailable)?;
    let cli = cli.canonicalize().map_err(unavailable)?;
    let mut child = Adapter(
        launch(&root, &cli, socket.path(), model_port, model)
            .and_then(|mut command| command.process_group(0).spawn())
            .map_err(unavailable)?,
    );
    let stdin = child
        .0
        .stdin
        .take()
        .ok_or_else(|| TalosError::internal("Missing ACP input."))?;
    let stdout = child
        .0
        .stdout
        .take()
        .ok_or_else(|| TalosError::internal("Missing ACP output."))?;
    let (started, ready) = tokio::sync::oneshot::channel();
    let session =
        talos_agent_provider_acp::run_dedicated_turn(stdin, stdout, &root, prompt, async {
            turn.verify_provider(AgentProviderKind::Pi).await?;
            started
                .send(())
                .map_err(|_| TalosError::authorization_denied())
        });
    let board = async {
        ready.await.map_err(|_| io::ErrorKind::Interrupted)?;
        socket.serve_adapter(&child.0, &cli, &turn).await
    };
    let result = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::select! {
            biased;
            result = session => result,
            result = board => Err(unavailable(result.err().unwrap_or_else(|| io::ErrorKind::BrokenPipe.into()))),
        }
    }).await;

    child.terminate().map_err(unavailable)?;
    tokio::time::timeout(Duration::from_secs(2), child.0.wait())
        .await
        .map_err(|_| {
            TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Pi ACP process did not exit.",
            )
        })?
        .map_err(unavailable)?;
    let answer =
        result.map_err(|_| TalosError::new(ErrorCode::Timeout, "Pi ACP Turn timed out."))??;
    turn.verify_provider(AgentProviderKind::Pi).await?;
    Ok(answer)
}

fn launch(
    root: &Path,
    cli: &Path,
    socket: &Path,
    port: NonZeroU16,
    model: &str,
) -> io::Result<Command> {
    let adapter = Path::new("/opt/homebrew/bin").join(talos_agent_provider_pi::DEFAULT_COMMAND);
    let node = Path::new("/opt/homebrew/bin/node").canonicalize()?;
    let socket = socket.canonicalize()?;
    for subdir in ["pi", "tmp", "home/.pi", "bin"] {
        fs::create_dir_all(root.join(subdir))?;
    }
    std::os::unix::fs::symlink(cli, root.join("bin/talos"))?;
    // Pi requires a key field even for a local unauthenticated model.
    let models = serde_json::json!({"providers":{"local":{
        "baseUrl":format!("http://127.0.0.1:{port}/v1"),"api":"openai-completions",
        "apiKey":"local","models":[{"id":model}]
    }}});
    let settings = serde_json::json!({
        "defaultProvider":"local", "defaultModel":model, "retry":{"enabled":false},
        "shellPath":"/bin/bash"
    });
    fs::write(root.join("pi/models.json"), models.to_string())?;
    fs::write(root.join("pi/settings.json"), settings.to_string())?;

    let mut policy = include_str!("swarm_pi.sbpl").to_owned();
    let mut params = vec![
        format!("-DROOT={}", root.display()),
        format!("-DCLI={}", cli.display()),
        format!("-DNODE={}", node.display()),
        format!("-DSOCKET={}", socket.display()),
        format!("-DMODEL=localhost:{port}"),
    ];
    for (i, path) in root.ancestors().skip(1).enumerate() {
        policy.push_str(&format!(
            r#"(allow file-read-metadata (literal (param "ANCESTOR_{i}")))"#
        ));
        params.push(format!("-DANCESTOR_{i}={}", path.display()));
    }
    let mut command = Command::new(talos_macos_sandbox::MACOS_SANDBOX_EXECUTABLE);
    command
        .env_clear()
        .current_dir(root)
        .arg("-p")
        .arg(policy)
        .args(params)
        .arg("--")
        .arg(adapter)
        .env(
            "PATH",
            format!("{}/bin:/opt/homebrew/bin:/usr/bin:/bin", root.display()),
        )
        .env("HOME", root.join("home"))
        .env("TMPDIR", root.join("tmp"))
        .env("OPENSSL_CONF", "/dev/null")
        .env("PI_CODING_AGENT_DIR", root.join("pi"))
        .env("PI_ACP_PI_COMMAND", "/opt/homebrew/bin/pi")
        .env("PI_OFFLINE", "1")
        .env(ROLE_SOCKET_ENV, socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}
