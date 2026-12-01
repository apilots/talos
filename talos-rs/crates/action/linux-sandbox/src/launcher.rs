use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use talos_sandbox_spi::{AbsolutePathBuf, NetworkIsolationSpec, SandboxStdin};

use crate::protocol::{LauncherRequest, MAX_LAUNCHER_PAYLOAD_BYTES};

const LINUX_RUNTIME_READ_ROOTS: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr",
    "/etc",
    "/lib",
    "/lib64",
    "/nix/store",
    "/run/current-system/sw",
];

pub(crate) fn run() -> Result<(), String> {
    match std::env::args().nth(1).as_deref() {
        Some("--outer") => run_outer(),
        Some("--inner-restricted") => run_inner(/* restricted */ true),
        Some("--inner-enabled") => run_inner(/* restricted */ false),
        Some("--probe-seccomp") => crate::seccomp::apply_restricted_network_filter(),
        _ => Err("expected an internal launcher mode".to_string()),
    }
}

fn run_outer() -> Result<(), String> {
    let request = read_request()?;
    request.validate()?;
    let options = stage_bubblewrap_arguments(&build_bubblewrap_options(&request)?)?;
    restore_target_stdin(&request.command.stdin)?;
    let mut args = vec![
        "--args".to_string(),
        options.as_raw_fd().to_string(),
        "--".to_string(),
        path_arg(&request.helper_executable)?,
        match request.network {
            NetworkIsolationSpec::Restricted => "--inner-restricted".to_string(),
            NetworkIsolationSpec::Enabled => "--inner-enabled".to_string(),
        },
        path_arg(&request.command.program)?,
    ];
    args.extend(request.command.args.iter().cloned());
    exec(&request.bubblewrap_executable, &args)
}

fn run_inner(restricted: bool) -> Result<(), String> {
    let args = std::env::args().skip(2).collect::<Vec<_>>();
    let Some((program, command_args)) = args.split_first() else {
        return Err("inner launcher requires a target command".to_string());
    };
    if restricted {
        crate::seccomp::apply_restricted_network_filter()?;
    }
    exec(Path::new(program), command_args)
}

fn read_request() -> Result<LauncherRequest, String> {
    let mut payload = Vec::new();
    std::io::stdin()
        .take((MAX_LAUNCHER_PAYLOAD_BYTES + 1) as u64)
        .read_to_end(&mut payload)
        .map_err(|error| format!("failed to read launcher request: {error}"))?;
    if payload.len() > MAX_LAUNCHER_PAYLOAD_BYTES {
        return Err("launcher request exceeds the payload limit".to_string());
    }
    serde_json::from_slice(&payload)
        .map_err(|error| format!("invalid launcher request payload: {error}"))
}

fn build_bubblewrap_options(request: &LauncherRequest) -> Result<Vec<String>, String> {
    let mut args = vec![
        "--new-session".to_string(),
        "--die-with-parent".to_string(),
        "--tmpfs".to_string(),
        "/".to_string(),
        "--unshare-user".to_string(),
        "--unshare-pid".to_string(),
    ];
    if request.network == NetworkIsolationSpec::Restricted {
        args.push("--unshare-net".to_string());
    }
    for root in LINUX_RUNTIME_READ_ROOTS
        .iter()
        .map(Path::new)
        .filter(|root| root.exists())
    {
        push_mount(&mut args, "--ro-bind", root);
    }
    mount_network_resolver(&mut args, request.network, Path::new("/etc/resolv.conf"));
    push_mount(&mut args, "--ro-bind", request.helper_executable.as_path());
    push_mount(&mut args, "--ro-bind", request.command.program.as_path());
    for root in &request.file_system.readable_roots {
        push_mount(&mut args, "--ro-bind", root);
    }
    // A readable host root must not shadow the private pseudo-filesystems.
    args.extend([
        "--dev".to_string(),
        "/dev".to_string(),
        "--proc".to_string(),
        "/proc".to_string(),
    ]);
    for root in &request.file_system.writable_roots {
        push_mount(&mut args, "--bind", root);
    }
    for root in &request.file_system.denied_roots {
        if root.is_file() {
            // Mask file contents with a read-only empty device; tmpfs requires a directory.
            args.extend([
                "--ro-bind".to_string(),
                "/dev/null".to_string(),
                path_arg(root)?,
            ]);
        } else {
            args.push("--tmpfs".to_string());
            args.push(path_arg(root)?);
        }
    }

    args.push("--clearenv".to_string());
    for (key, value) in &request.command.env {
        args.extend(["--setenv".to_string(), key.clone(), value.clone()]);
    }
    args.extend(["--chdir".to_string(), path_arg(&request.command.cwd)?]);
    Ok(args)
}

fn restore_target_stdin(stdin: &SandboxStdin) -> Result<(), String> {
    let source = match stdin {
        SandboxStdin::Closed => File::open("/dev/null")
            .map_err(|error| format!("failed to open /dev/null for target stdin: {error}"))?,
        SandboxStdin::Bytes(bytes) => stage_payload(bytes)?,
    };
    // SAFETY: source is a valid open fd and STDIN_FILENO is the intended target.
    if unsafe { libc::dup2(source.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(format!(
            "failed to restore target stdin: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn stage_payload(payload: &[u8]) -> Result<File, String> {
    // SAFETY: the name is a static C string and the flags are documented memfd flags.
    let fd = unsafe { libc::memfd_create(c"talos-sandbox-payload".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(format!(
            "failed to create sandbox payload: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: memfd_create returned an owned open descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(payload)
        .map_err(|error| format!("failed to stage sandbox payload: {error}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("failed to rewind sandbox payload: {error}"))?;
    Ok(file)
}

fn stage_bubblewrap_arguments(args: &[String]) -> Result<File, String> {
    let mut payload = Vec::new();
    for arg in args {
        let arg = CString::new(arg.as_bytes())
            .map_err(|_| "launcher argument contains a NUL byte".to_string())?;
        payload.extend_from_slice(arg.as_bytes_with_nul());
    }
    let file = stage_payload(&payload)?;
    // SAFETY: the owned descriptor must survive exec so bubblewrap can consume --args.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) } < 0 {
        return Err(format!(
            "failed to pass sandbox arguments: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(file)
}

fn mount_network_resolver(args: &mut Vec<String>, network: NetworkIsolationSpec, resolver: &Path) {
    if network != NetworkIsolationSpec::Enabled {
        return;
    }
    if let Some((source, destination)) = network_resolver_mount(resolver) {
        args.extend(["--ro-bind-try".to_owned(), source, destination]);
    }
}

fn network_resolver_mount(resolver: &Path) -> Option<(String, String)> {
    let source = resolver.canonicalize().ok()?;
    if !source.is_file() {
        return None;
    }
    let config_dir = resolver.parent()?;
    let mut entry = resolver.to_path_buf();
    // Preserve links in already mounted system directories. A link outside
    // them can be satisfied by mounting the final file at that first hop.
    for _ in 0..40 {
        let target = entry.read_link().ok()?;
        entry = AbsolutePathBuf::new(entry.parent()?.join(target))
            .ok()?
            .into_path_buf();
        if !entry.starts_with(config_dir)
            && !LINUX_RUNTIME_READ_ROOTS
                .iter()
                .any(|root| entry.starts_with(root))
        {
            return Some((source.to_str()?.to_owned(), entry.to_str()?.to_owned()));
        }
    }
    None
}

fn push_mount(args: &mut Vec<String>, operation: &str, root: &Path) {
    let root = root.as_os_str().to_string_lossy().into_owned();
    args.extend([operation.to_string(), root.clone(), root]);
}

fn path_arg(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| format!("launcher path is not UTF-8: {}", path.display()))
}

fn exec(program: &Path, args: &[String]) -> Result<(), String> {
    let program_c = CString::new(program.as_os_str().as_bytes())
        .map_err(|_| format!("program contains a NUL byte: {}", program.display()))?;
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push(program_c.clone());
    for arg in args {
        argv.push(
            CString::new(arg.as_bytes())
                .map_err(|_| "launcher argument contains a NUL byte".to_string())?,
        );
    }
    let mut pointers = argv.iter().map(|arg| arg.as_ptr()).collect::<Vec<_>>();
    pointers.push(std::ptr::null());

    // SAFETY: program and argv are valid C strings and remain alive for execv.
    unsafe { libc::execv(program_c.as_ptr(), pointers.as_ptr()) };
    Err(format!(
        "failed to exec {}: {}",
        program.display(),
        std::io::Error::last_os_error()
    ))
}

#[cfg(test)]
#[path = "launcher_tests.rs"]
mod tests;
