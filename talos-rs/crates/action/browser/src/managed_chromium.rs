use super::*;
use tokio_util::task::AbortOnDropHandle;

#[derive(Clone)]
pub(super) enum ChromeState {
    Stopped,
    Starting,
    Ready(String),
    Failed(TalosError),
}
pub(super) type ChromeTask = AbortOnDropHandle<()>;

pub(super) fn launch(
    root: PathBuf,
    executable: PathBuf,
    home_url: String,
    driver: Driver,
    status: watch::Sender<ChromeState>,
) -> ChromeTask {
    AbortOnDropHandle::new(tokio::spawn(async move {
        let started = tokio::time::timeout(
            Duration::from_secs(25),
            start(&root, &executable, &home_url, &driver),
        )
        .await
        .map_err(|err| {
            TalosError::from_source(
                ErrorCode::Timeout,
                "Chromium did not become ready in time.",
                err,
            )
        })
        .and_then(|result| result);
        let error = match started {
            Ok((mut child, endpoint, _lock)) => {
                status.send_replace(ChromeState::Ready(endpoint));
                match child.wait().await {
                    Ok(_) => driver
                        .pressed
                        .clear()
                        .err()
                        .unwrap_or_else(|| unavailable("Chromium exited.")),
                    Err(error) => {
                        TalosError::internal_with_source("Failed to monitor Chromium.", error)
                    }
                }
            }
            Err(error) => error,
        };
        status.send_replace(ChromeState::Failed(error));
    }))
}

async fn start(
    root: &Path,
    executable: &Path,
    home_url: &str,
    driver: &Driver,
) -> TalosResult<(BrowserProcess, String, talos_fs::FileLock)> {
    if !driver.script.is_file() {
        return Err(unavailable("The packaged browser driver is missing."));
    }
    let authority = root.join("Xauthority");
    protect_directory(&driver.downloads)?;
    let profile = root.join("profile");
    protect_directory(&profile)?;
    let lock = talos_fs::StdFileSystem
        .try_file_lock(&root.join("profile.lock"))?
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                "Another runtime owns this browser profile.",
            )
        })?;
    #[cfg(target_os = "linux")]
    {
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").map_err(|error| {
            TalosError::internal_with_source(
                "Failed to read the browser container hostname.",
                error,
            )
        })?;
        recover_container_profile(&profile, hostname.trim()).map_err(|error| {
            TalosError::internal_with_source("Failed to inspect the browser profile lock.", error)
        })?;
    }
    let active = profile.join("DevToolsActivePort");
    if active.exists() {
        talos_fs::remove_file(&active)?;
    }
    let mut chrome = command(executable, &authority);
    chrome
        .args([
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            // The pinned Chrome for Testing keeps its supervised process/CDP
            // alive when users close the last window; the dock opens a new one.
            "--keep-alive-for-test",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("--window-size=1280,760")
        .arg("--window-position=80,50")
        .arg(format!("--homepage={home_url}"))
        .arg(home_url);
    let mut child = BrowserProcess::spawn(chrome, driver.cleanup.clone())?;
    loop {
        if let Ok(value) = tokio::fs::read_to_string(&active).await {
            let mut lines = value.lines();
            let port = lines.next().and_then(|port| port.parse::<u16>().ok());
            let path = lines.next();
            if let (Some(port), Some(path)) = (port, path) {
                if port == 0
                    || !path.starts_with("/devtools/browser/")
                    || path.len() > 128
                    || path.chars().any(char::is_control)
                {
                    return Err(unavailable("The managed browser endpoint is invalid."));
                }
                if TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
                    .await
                    .is_ok()
                {
                    return Ok((child, format!("ws://127.0.0.1:{port}{path}"), lock));
                }
            }
        }
        if child
            .inner_mut()
            .try_wait()
            .map_err(|error| TalosError::internal_with_source("Failed to check Chromium.", error))?
            .is_some()
        {
            return Err(unavailable("Chromium exited during startup."));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
