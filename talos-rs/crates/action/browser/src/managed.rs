//! Standard Docker image browser processes. Native hosts never instantiate this backend.
use crate::process::BrowserProcess;
use crate::{
    driver::{Driver, DriverState},
    BrowserAction, BrowserBackend, BrowserDispatch, BrowserFuture,
};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::FileSystem;
use talos_types::{BrowserReadiness, BrowserTargetKind, McpCallToolResponse};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::TcpStream,
    process::Command,
    sync::Mutex as AsyncMutex,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Package {
    schema_version: u32,
    browser_use_version: String,
    chromium_version: String,
    python: PathBuf,
    driver: PathBuf,
    chromium: PathBuf,
}
#[path = "managed_chromium.rs"]
mod chromium;
use chromium::{ChromeState, ChromeTask};
use tokio::sync::watch;

struct Components {
    children: Vec<BrowserProcess>,
    home_url: String,
    chrome: Option<ChromeTask>,
    _display_lock: talos_fs::FileLock,
}
impl Components {
    fn ensure_running(&mut self) -> TalosResult<()> {
        for (index, child) in self.children.iter_mut().enumerate() {
            if let Some(status) = child.inner_mut().try_wait().map_err(|error| {
                TalosError::internal_with_source(
                    "Browser process health could not be checked.",
                    error,
                )
            })? {
                return Err(TalosError::from_source(
                    ErrorCode::ServiceUnavailable,
                    "A managed browser component exited. Restart the runtime before continuing.",
                    std::io::Error::other(format!("Component {index} exited with {status}.")),
                ));
            }
        }
        Ok(())
    }
}

pub struct ManagedBrowser {
    package: Package,
    home: PathBuf,
    driver: Driver,
    components: AsyncMutex<Option<Components>>,
    state: AsyncMutex<DriverState>,
    status: watch::Sender<ChromeState>,
}
impl ManagedBrowser {
    /// Only the composition root passes the standard image's protected resource directory.
    pub(crate) fn prepared(
        home: PathBuf,
        resources: &Path,
        python: &Path,
        version: &str,
    ) -> TalosResult<Arc<Self>> {
        if !cfg!(target_os = "linux") {
            return Err(unavailable(
                "Managed Docker browser resources require Linux.",
            ));
        }
        let mut package: Package = talos_fs::read_json(&resources.join("runtime.json"))?;
        if package.schema_version != 1
            || package.browser_use_version.is_empty()
            || package.chromium_version != "156.0.8078.4"
        {
            return Err(unavailable(
                "The packaged browser runtime version is unsupported.",
            ));
        }
        for path in [&package.driver, &package.chromium] {
            if !path.is_absolute() || !path.starts_with(resources) {
                return Err(unavailable("The packaged browser runtime is incomplete."));
            }
        }
        if !python.is_absolute() || !python.is_file() || version.is_empty() {
            return Err(unavailable(
                "The verified browser dependency environment is incomplete.",
            ));
        }
        package.python = python.to_path_buf();
        package.browser_use_version = version.to_owned();
        let downloads = home.join("browser/downloads");
        Ok(Arc::new(Self {
            driver: Driver {
                python: package.python.clone(),
                script: package.driver.clone(),
                downloads,
                pressed: Default::default(),
                cleanup: Default::default(),
            },
            package,
            home,
            components: AsyncMutex::new(None),
            state: AsyncMutex::new(Default::default()),
            status: watch::Sender::new(ChromeState::Stopped),
        }))
    }
    pub async fn endpoint(&self) -> TalosResult<String> {
        let mut status = self.ensure_desktop(true).await?;
        loop {
            match status.borrow_and_update().clone() {
                ChromeState::Ready(endpoint) => return Ok(endpoint),
                ChromeState::Failed(error) => return Err(error),
                ChromeState::Stopped => return Err(unavailable("The managed browser is stopped.")),
                ChromeState::Starting => {}
            }
            status
                .changed()
                .await
                .map_err(|_| unavailable("The managed browser stopped."))?;
        }
    }

    async fn ensure_desktop(
        &self,
        retry_browser: bool,
    ) -> TalosResult<watch::Receiver<ChromeState>> {
        let mut components = self.components.lock().await;
        let desktop = if let Some(desktop) = components.as_mut() {
            if let Err(error) = desktop.ensure_running() {
                self.status.send_replace(ChromeState::Failed(error.clone()));
                return Err(error);
            }
            desktop
        } else {
            self.driver.cleanup.drain().await?;
            self.status.send_replace(ChromeState::Starting);
            let _startup = DesktopStartup(Some(&self.status));
            let started = tokio::time::timeout(Duration::from_secs(25), self.start_desktop())
                .await
                .map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::Timeout,
                        "The remote desktop did not become ready in time.",
                        error,
                    )
                })
                .and_then(|result| result);
            match started {
                Ok(desktop) => {
                    _startup.complete();
                    components.insert(desktop)
                }
                Err(error) => {
                    self.status.send_replace(ChromeState::Failed(error.clone()));
                    return Err(error);
                }
            }
        };
        if desktop.chrome.is_none()
            || (retry_browser
                && desktop
                    .chrome
                    .as_ref()
                    .is_some_and(|task| task.is_finished()))
        {
            self.status.send_replace(ChromeState::Starting);
            desktop.chrome = Some(chromium::launch(
                self.home.join("browser"),
                self.package.chromium.clone(),
                desktop.home_url.clone(),
                self.driver.clone(),
                self.status.clone(),
            ));
        }
        Ok(self.status.subscribe())
    }
    async fn start_desktop(&self) -> TalosResult<Components> {
        #[cfg(unix)]
        if unsafe { libc::geteuid() } == 0 {
            return Err(unavailable(
                "The managed browser must run as a non-root user.",
            ));
        }
        let root = self.home.join("browser");
        protect_directory(&root)?;
        let profile = root.join("profile");
        let lock = talos_fs::StdFileSystem
            .try_file_lock(&root.join("desktop.lock"))?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::Conflict, "Another runtime owns this desktop.")
            })?;
        let authority = root.join("Xauthority");
        let mut auth = Command::new("/usr/bin/xauth");
        auth.args(["-f"])
            .arg(&authority)
            .args(["add", ":99", "."])
            .arg(uuid::Uuid::new_v4().simple().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let result = auth.status().await.map_err(|error| {
            TalosError::internal_with_source(
                "Failed to prepare browser display authentication.",
                error,
            )
        })?;
        if !result.success() {
            return Err(unavailable(
                "Browser display authentication could not be prepared.",
            ));
        }
        cleanup_stale_x()?;
        let mut running = Components {
            children: Vec::new(),
            home_url: String::new(),
            chrome: None,
            _display_lock: lock,
        };
        let mut homepage = command(&self.package.python, &authority);
        homepage
            .arg("-I")
            .arg("/opt/talos/browser/desktop/home_server.py")
            .stdout(Stdio::piped());
        let mut homepage = BrowserProcess::spawn(homepage, self.driver.cleanup.clone())?;
        let output = homepage
            .inner_mut()
            .stdout()
            .take()
            .ok_or_else(|| unavailable("The packaged homepage startup output is missing."))?;
        let mut ready = String::new();
        BufReader::new(output.take(7))
            .read_line(&mut ready)
            .await
            .map_err(|error| {
                TalosError::internal_with_source("The packaged homepage did not start.", error)
            })?;
        let port = ready
            .strip_suffix('\n')
            .filter(|line| {
                !line.is_empty()
                    && line.len() <= 5
                    && line.bytes().all(|byte| byte.is_ascii_digit())
            })
            .and_then(|line| line.parse::<u16>().ok())
            .filter(|port| *port != 0)
            .ok_or_else(|| unavailable("The packaged homepage endpoint is invalid."))?;
        let home_url = format!("http://127.0.0.1:{port}/home.html");
        running.children.push(homepage);
        running.ensure_running()?;
        let mut xvfb = command("/usr/bin/Xvfb", &authority);
        xvfb.args([
            ":99",
            "-screen",
            "0",
            "1440x900x24",
            "-nolisten",
            "tcp",
            "-auth",
        ])
        .arg(&authority);
        running
            .children
            .push(BrowserProcess::spawn(xvfb, self.driver.cleanup.clone())?);
        loop {
            running.ensure_running()?;
            let mut probe = command("/usr/bin/xdpyinfo", &authority);
            probe.arg("-display").arg(":99");
            if tokio::time::timeout(Duration::from_secs(1), probe.status())
                .await
                .is_ok_and(|value| value.is_ok_and(|status| status.success()))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut wm = command("/usr/bin/openbox", &authority);
        wm.args([
            "--sm-disable",
            "--config-file",
            "/opt/talos/browser/desktop/openbox.xml",
        ])
        .env("TALOS_BROWSER_PROFILE", &profile)
        .env("TALOS_BROWSER_HOME_URL", &home_url);
        running
            .children
            .push(BrowserProcess::spawn(wm, self.driver.cleanup.clone())?);
        loop {
            running.ensure_running()?;
            let mut probe = command("/usr/bin/xprop", &authority);
            probe
                .args(["-root", "_NET_SUPPORTING_WM_CHECK"])
                .stdout(Stdio::piped())
                .kill_on_drop(true);
            if tokio::time::timeout(Duration::from_secs(1), probe.output())
                .await
                .is_ok_and(|result| {
                    result.is_ok_and(|output| {
                        output.status.success() && window_manager_ready(&output.stdout)
                    })
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut background = command("/usr/bin/feh", &authority);
        background.args([
            "--no-fehbg",
            "--bg-fill",
            "/opt/talos/browser/desktop/wallpaper.png",
        ]);
        let mut background = BrowserProcess::spawn(background, self.driver.cleanup.clone())?;
        let result = background.wait().await.map_err(|error| {
            TalosError::internal_with_source(
                "Failed to prepare the managed desktop background.",
                error,
            )
        })?;
        if !result.success() {
            return Err(unavailable(
                "The managed desktop background is unavailable.",
            ));
        }
        let mut dock = command("/usr/bin/tint2", &authority);
        dock.args(["-c", "/opt/talos/browser/desktop/tint2rc"])
            .env("TALOS_BROWSER_PROFILE", &profile)
            .env("TALOS_BROWSER_HOME_URL", &home_url);
        running
            .children
            .push(BrowserProcess::spawn(dock, self.driver.cleanup.clone())?);
        let mut vnc = command("/usr/bin/x11vnc", &authority);
        vnc.args([
            "-display",
            ":99",
            "-rfbport",
            "5900",
            "-listen",
            "127.0.0.1",
            "-no6",
            "-rfbportv6",
            "0",
            "-forever",
            "-shared",
            "-nopw",
            "-noxdamage",
            "-xkb",
            "-nosel",
            "-noclipboard",
            "-noprimary",
        ]);
        running
            .children
            .push(BrowserProcess::spawn(vnc, self.driver.cleanup.clone())?);
        loop {
            running.ensure_running()?;
            if TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, 5900))
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        running.ensure_running()?;
        running.home_url = home_url;
        Ok(running)
    }
}
impl BrowserBackend for ManagedBrowser {
    fn desktop(&self) -> BrowserFuture<'_, TcpStream> {
        Box::pin(async move {
            self.ensure_desktop(false).await?;
            TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, 5900))
                .await
                .map_err(|error| {
                    TalosError::from_source(
                        ErrorCode::ServiceUnavailable,
                        "The private desktop server is unavailable.",
                        error,
                    )
                })
        })
    }
    fn readiness(&self, target: BrowserTargetKind) -> BrowserReadiness {
        if target != BrowserTargetKind::Managed {
            return BrowserReadiness::Unavailable {
                error: unavailable("Docker containers use their managed browser.").to_api_error(),
            };
        }
        match &*self.status.borrow() {
            ChromeState::Stopped => BrowserReadiness::Stopped,
            ChromeState::Starting => BrowserReadiness::Starting,
            ChromeState::Ready(_) => BrowserReadiness::Ready,
            ChromeState::Failed(error) => BrowserReadiness::Unavailable {
                error: error.to_api_error(),
            },
        }
    }
    fn desktop_available(&self) -> bool {
        // This backend is instantiated only for the trusted Docker bundle.
        // Transient process failures belong to readiness and desktop() errors.
        true
    }
    fn execute(
        &self,
        action: BrowserAction,
        dispatch: BrowserDispatch,
    ) -> BrowserFuture<'_, McpCallToolResponse> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            dispatch.check()?;
            let endpoint = self.endpoint().await?;
            dispatch.check()?;
            {
                let _input = dispatch.input_permit().await?;
                self.release_inputs().await?;
            }
            self.driver
                .execute(endpoint, action, dispatch, &mut state)
                .await
        })
    }
    fn connect(&self, _user: String) -> BrowserFuture<'_, ()> {
        Box::pin(async {
            Err(unavailable(
                "Docker containers do not connect a user's native Chrome.",
            ))
        })
    }
    fn disconnect(&self, _user: String) -> BrowserFuture<'_, ()> {
        Box::pin(async {
            Err(unavailable(
                "Docker containers do not connect a user's native Chrome.",
            ))
        })
    }
    fn open_local(&self, _user: String) -> BrowserFuture<'_, ()> {
        Box::pin(async {
            Err(unavailable(
                "Open this Docker container's remote desktop from the conversation.",
            ))
        })
    }
    fn downloads_saved(
        &self,
        _user: String,
        _target: BrowserTargetKind,
        files: Vec<talos_types::ToolOutputFile>,
    ) -> BrowserFuture<'_, ()> {
        Box::pin(async move { crate::files::acknowledge_downloads(&self.driver.downloads, &files) })
    }
    fn release_inputs(&self) -> BrowserFuture<'_, ()> {
        Box::pin(async move {
            let held = self.driver.pressed.snapshot()?;
            if held.is_empty() {
                return Ok(());
            }
            let ChromeState::Ready(endpoint) = self.status.borrow().clone() else {
                return Err(unavailable(
                    "The browser input release cannot be confirmed.",
                ));
            };
            crate::proxy::release(endpoint, held).await?;
            self.driver.pressed.clear()
        })
    }
    fn shutdown(&self) -> BrowserFuture<'_, ()> {
        Box::pin(async move {
            let mut components = self.components.lock().await;
            if let Some(mut running) = components.take() {
                if let Some(mut task) = running.chrome.take() {
                    let state = self.status.borrow().clone();
                    if let ChromeState::Ready(endpoint) = state {
                        if crate::proxy::close_browser(endpoint).await.is_ok() {
                            let _ = tokio::time::timeout(Duration::from_secs(3), &mut task).await;
                        }
                    }
                    if !task.is_finished() {
                        task.abort();
                        let _ = task.await;
                    }
                }
                for child in running.children.iter_mut().rev() {
                    if let Err(error) = child.start_kill() {
                        if error.raw_os_error() != Some(libc::ESRCH) {
                            return Err(TalosError::from_source(
                                ErrorCode::RunCleanupUnconfirmed,
                                "Browser process termination could not be confirmed.",
                                error,
                            ));
                        }
                    }
                    tokio::time::timeout(Duration::from_secs(3), child.wait())
                        .await
                        .map_err(|error| {
                            TalosError::from_source(
                                ErrorCode::RunCleanupUnconfirmed,
                                "Browser process cleanup timed out.",
                                error,
                            )
                        })?
                        .map_err(|error| {
                            TalosError::from_source(
                                ErrorCode::RunCleanupUnconfirmed,
                                "Browser process exit could not be observed.",
                                error,
                            )
                        })?;
                }
            }
            self.driver.cleanup.drain().await?;
            self.status.send_replace(ChromeState::Stopped);
            Ok(())
        })
    }
}
fn command(program: impl AsRef<std::ffi::OsStr>, authority: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .env(
            "HOME",
            authority.parent().unwrap_or(Path::new("/home/talos")),
        )
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("DISPLAY", ":99")
        .env("XAUTHORITY", authority)
        .env("LANG", "C.UTF-8");
    command
}
fn protect_directory(path: &Path) -> TalosResult<()> {
    talos_fs::create_directory(path, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| {
                TalosError::internal_with_source(
                    "Failed to protect the browser profile directory.",
                    error,
                )
            },
        )?;
    }
    Ok(())
}
// Called under the exclusive browser profile lock. Docker replaces the hostname
// and private /tmp on recreation, while the user-data directory survives.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn recover_container_profile(profile: &Path, hostname: &str) -> std::io::Result<()> {
    use std::io::ErrorKind;

    let container_id = |name: &str| name.len() == 12 && name.bytes().all(|b| b.is_ascii_hexdigit());
    if !container_id(hostname) {
        return Ok(());
    }
    let lock = profile.join("SingletonLock");
    let owner = match std::fs::read_link(&lock) {
        Ok(owner) => owner,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let Some((host, pid)) = owner.to_str().and_then(|s| s.rsplit_once('-')) else {
        return Ok(());
    };
    if host == hostname || !container_id(host) || !pid.parse::<i32>().is_ok_and(|pid| pid > 0) {
        return Ok(());
    }
    match std::fs::metadata(profile.join("SingletonSocket")) {
        Err(e) if e.kind() == ErrorKind::NotFound => std::fs::remove_file(lock),
        Err(e) => Err(e),
        Ok(_) => Ok(()),
    }
}
fn cleanup_stale_x() -> TalosResult<()> {
    let lock = Path::new("/tmp/.X99-lock");
    if lock.exists() {
        let pid = std::fs::read_to_string(lock)
            .map_err(|error| {
                TalosError::internal_with_source(
                    "Failed to inspect the previous browser display.",
                    error,
                )
            })?
            .trim()
            .parse::<i32>()
            .map_err(|error| {
                TalosError::internal_with_source(
                    "The previous browser display lock is invalid.",
                    error,
                )
            })?;
        #[cfg(unix)]
        if pid <= 0
            || unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Another process owns the browser display.",
            ));
        }
        talos_fs::remove_file(lock)?;
        let socket = Path::new("/tmp/.X11-unix/X99");
        if socket.exists() {
            talos_fs::remove_file(socket)?;
        }
    }
    Ok(())
}
fn unavailable(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::ServiceUnavailable, message)
}

fn window_manager_ready(output: &[u8]) -> bool {
    std::str::from_utf8(output)
        .ok()
        .and_then(|text| text.split("window id #").nth(1))
        .and_then(|id| id.trim().strip_prefix("0x"))
        .and_then(|id| u64::from_str_radix(id, 16).ok())
        .is_some_and(|id| id != 0)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn window_manager_readiness_requires_an_announced_nonzero_window() {
        assert!(window_manager_ready(
            b"_NET_SUPPORTING_WM_CHECK(WINDOW): window id # 0x20020b\n"
        ));
        for output in [
            b"_NET_SUPPORTING_WM_CHECK:  no such atom on any window.\n".as_slice(),
            b"_NET_SUPPORTING_WM_CHECK(WINDOW): window id # 0x0\n",
            b"invalid",
        ] {
            assert!(!window_manager_ready(output));
        }
    }

    #[tokio::test]
    async fn startup_health_rejects_an_exited_component_before_reporting_ready() {
        let cleanup = Arc::new(crate::process::ProcessCleanup::default());
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 7"]);
        let mut child = BrowserProcess::spawn(command, cleanup.clone()).unwrap();
        child.wait().await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let lock = talos_fs::StdFileSystem
            .try_file_lock(&home.path().join("profile.lock"))
            .unwrap()
            .unwrap();
        let mut components = Components {
            children: vec![child],
            home_url: String::new(),
            chrome: None,
            _display_lock: lock,
        };
        assert!(components
            .ensure_running()
            .unwrap_err()
            .is_code(ErrorCode::ServiceUnavailable));
        drop(components);
        cleanup.drain().await.unwrap();
    }
}

#[cfg(all(test, unix))]
#[path = "managed_tests.rs"]
mod capability_tests;

// Cancellation drops the startup future before it can publish a result.
struct DesktopStartup<'a>(Option<&'a watch::Sender<ChromeState>>);
impl DesktopStartup<'_> {
    fn complete(mut self) {
        self.0.take();
    }
}
impl Drop for DesktopStartup<'_> {
    fn drop(&mut self) {
        let Some(status) = self.0 else { return };
        status.send_if_modified(|state| {
            if matches!(state, ChromeState::Starting) {
                *state = ChromeState::Stopped;
                return true;
            }
            false
        });
    }
}
