use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

mod cli;

use talos_error::ErrorCode;
use talos_sdk::{
    now_ms, open_external_url, CloudLoginClientKind, CloudLoginStartRequest,
    CloudLoginStatusRequest, CloudLoginStatusResponse, GatewayClient as SdkGatewayClient,
    UserCurrentRequest,
};
use talos_sdk_embedded::EmbeddedServerClient;
use talos_tui::run_tui_app_with_gateway_client;

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    // Runtime teardown can log while dropping background tasks. Flush the
    // logging worker only after that runtime has been dropped.
    let mut log_guard = None;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match runtime.block_on(run(&mut log_guard)) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) if error.is::<cli::ExecWaitingForInput>() => {
            Ok(ExitCode::from(cli::ExecWaitingForInput::EXIT_CODE))
        }
        Err(error) => {
            let Some(error) = error.downcast_ref::<talos_error::TalosError>() else {
                eprintln!("{error}");
                return Ok(ExitCode::from(1));
            };
            eprintln!("{}", error.to_api_error().message);
            let code = if error.is_code(talos_error::ErrorCode::SessionHeld) {
                4
            } else {
                1
            };
            Ok(ExitCode::from(code))
        }
    }
}

async fn run(
    log_guard: &mut Option<talos_logging::LogGuard>,
) -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--browser-mcp") {
        if let Err(error) = talos_base::run_browser_mcp().await {
            talos_base::exit_with_error("Browser MCP failed", error);
        }
        return Ok(());
    }
    let mode = match talos_cli::parse(std::env::args_os()) {
        Ok(mode) => mode,
        Err(error) => error.exit(),
    };
    let (kind, exec) = match mode {
        talos_cli::Mode::Gateway(command) => {
            // ACP masks inherited Gateway variables with empty strings.
            if std::env::var_os(talos_types::harness_gateway::HarnessGateway::WORKTREE_STDIO)
                .is_some_and(|value| value == "1")
            {
                // No credentials or socket in this mode. The caller must independently
                // authorize the exact argv before executing it with its own attachment.
                command
                    .local_worktree()
                    .ok_or("Expected a local worktree command.")?;
                println!(
                    "{}",
                    serde_json::to_string(&std::env::args().skip(1).collect::<Vec<_>>())?
                );
                return Ok(());
            }
            let config = match &command.gateway {
                Some(endpoint) => {
                    use std::io::{IsTerminal, Read};
                    let stdin = std::io::stdin();
                    if stdin.is_terminal() {
                        return Err("Pipe a user token to --token-stdin.".into());
                    }
                    let mut token = String::new();
                    stdin.lock().take(16385).read_to_string(&mut token)?;
                    if token.len() > 16384 {
                        return Err("Gateway token is too long.".into());
                    }
                    talos_sdk::GatewayClientConfig::explicit(
                        endpoint,
                        token.trim_end_matches(['\r', '\n']).to_owned().into(),
                    )?
                }
                None => Default::default(),
            };
            let mut client = talos_sdk::connect_gateway(config).await?;
            let result = talos_cli::run_api(command, &mut client, &mut std::io::stdout()).await;
            let shutdown = SdkGatewayClient::shutdown(&mut client).await;
            result?;
            shutdown?;
            return Ok(());
        }
        talos_cli::Mode::Tui => (talos_error::SessionOwnerKind::Tui, None),
        talos_cli::Mode::Exec(cmd) => (talos_error::SessionOwnerKind::Exec, Some(cmd)),
    };
    let _home = match talos_base::LocalProduct::Tui.enter().await? {
        talos_base::ClientAccess::Granted(lease) => lease,
        talos_base::ClientAccess::Busy(version) => {
            return Err(format!(
                "Talos {version} is using this data directory. Close it before upgrading."
            )
            .into());
        }
        talos_base::ClientAccess::RequiresHostUpgrade(version) => {
            return Err(format!("Start Desktop or Server {version} to complete the pending upgrade before using TUI.").into());
        }
        talos_base::ClientAccess::RequiresVersion(version) => {
            return Err(version_help(&version).into());
        }
    };
    let ownership = talos_base::SessionOwnershipPolicy { kind };
    if let Some(cmd) = exec {
        let mut client = create_embedded_client(log_guard, ownership).await?;
        ensure_authenticated(&mut client, CloudLoginClientKind::Cli, "Talos CLI").await?;
        cli::run_exec(client, cmd).await
    } else {
        run_embedded_tui(log_guard, ownership).await
    }
}

fn version_help(version: &str) -> String {
    let current = env!("CARGO_PKG_VERSION");
    let message = format!("Talos TUI {current} cannot use this data directory. Use TUI {version} or upgrade the Desktop or Server that owns this directory.");
    if version.contains("SNAPSHOT") {
        return format!("{message} Use a separate TALOS_HOME for development builds.");
    }
    format!("{message}\nInstall the matching TUI with\n  curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/download/v{version}/install.sh | sh -s -- --version {version}")
}

async fn create_embedded_client(
    log_guard: &mut Option<talos_logging::LogGuard>,
    session_ownership: talos_base::SessionOwnershipPolicy,
) -> Result<EmbeddedServerClient, Box<dyn std::error::Error>> {
    let logging_options = talos_base::TalosServerOptions {
        logging_stdout: Some(false),
        session_ownership: Some(session_ownership),
        computer_registration: talos_base::ComputerRegistration::LocalOnly,
        ..Default::default()
    };
    let app_server = talos_base::run_embedded_app_server(Some(&logging_options)).await?;
    *log_guard = Some(app_server.log_guard);
    let client = EmbeddedServerClient::from_runtime(app_server.runtime).await?;
    Ok(client)
}

async fn run_embedded_tui(
    log_guard: &mut Option<talos_logging::LogGuard>,
    session_ownership: talos_base::SessionOwnershipPolicy,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut client = create_embedded_client(log_guard, session_ownership).await?;
    ensure_authenticated(&mut client, CloudLoginClientKind::Tui, "Talos TUI").await?;
    let gateway_client: Arc<dyn talos_tui::GatewayClient> = Arc::new(client);
    run_tui_app_with_gateway_client(gateway_client).await
}

async fn ensure_authenticated<C>(
    client: &mut C,
    client_kind: CloudLoginClientKind,
    client_name: &'static str,
) -> Result<(), Box<dyn std::error::Error>>
where
    C: SdkGatewayClient + Send,
{
    match SdkGatewayClient::current_user(client, UserCurrentRequest {}).await {
        Ok(_) => Ok(()),
        Err(error) if error.is_code(ErrorCode::Unauthenticated) => {
            login_with_cloud(client, client_kind, client_name).await
        }
        Err(error) => Err(Box::new(error)),
    }
}

async fn login_with_cloud<C>(
    client: &mut C,
    client_kind: CloudLoginClientKind,
    client_name: &'static str,
) -> Result<(), Box<dyn std::error::Error>>
where
    C: SdkGatewayClient + Send,
{
    let start = SdkGatewayClient::start_cloud_login(
        client,
        CloudLoginStartRequest {
            client_name: client_name.to_string(),
            client_kind,
        },
    )
    .await?;
    print_login_instructions(&start.login_url, &start.user_code);
    let browser_opened = std::env::var("TALOS_TUI_NO_BROWSER").is_err()
        && open_external_url(&start.login_url).is_ok();
    if browser_opened {
        eprintln!("Browser opened. If it did not appear, copy the URL above into your browser.");
    } else {
        eprintln!("Open the URL above in your browser to authorize Talos.");
    }

    loop {
        if now_ms() >= start.expires_at_ms {
            return Err("Cloud login expired".into());
        }
        match SdkGatewayClient::cloud_login_status(
            client,
            CloudLoginStatusRequest {
                login_id: start.login_id.clone(),
            },
        )
        .await?
        {
            CloudLoginStatusResponse::Pending { interval_ms } => {
                eprint!("\rWaiting for Cloud authorization...");
                let _ = std::io::stderr().flush();
                tokio::time::sleep(Duration::from_millis(interval_ms.max(500))).await;
            }
            CloudLoginStatusResponse::Authenticated { user, .. } => {
                eprintln!("\rAuthenticated as {}. Starting Talos...", user.username);
                clear_terminal();
                return Ok(());
            }
            CloudLoginStatusResponse::Denied => return Err("Cloud login was denied".into()),
            CloudLoginStatusResponse::Expired => return Err("Cloud login expired".into()),
        }
    }
}

fn print_login_instructions(login_url: &str, user_code: &str) {
    eprintln!();
    eprintln!("Talos Cloud login required.");
    eprintln!("Open this URL to authorize Talos:");
    eprintln!("{}", login_url);
    eprintln!("Code: {}", user_code);
    eprintln!();
}

fn clear_terminal() {
    eprint!("\x1b[2J\x1b[3J\x1b[H");
    let _ = std::io::stderr().flush();
}
