# Talos TUI and standalone Worker installer

[Chinese](README_zh.md)

Current TUI and Worker releases support Linux AMD64/ARM64 and macOS Apple Silicon (ARM64).
macOS Intel builds and native CI installation are disabled. The installer can
select older Intel bundles by explicit version when those assets exist.

Portable Linux TUI and Worker builds use one package per architecture, with a Debian 12
equivalent userspace baseline: glibc 2.36, OpenSSL 3.0 ABI (`libssl.so.3` and
`libcrypto.so.3`), and `libgcc_s.so.1`. AMD64 uses generic x86-64/SSE2; ARM64 uses
ARMv8-A/NEON. They are not separate distribution-specific packages. See the
[release compatibility contract](../../docs/development/RELEASE.md) for build and
same-package runtime acceptance. Older releases retain their original library
requirements. The installer does not upgrade the system libc or OpenSSL.

Linux sandboxing additionally requires the existing system bubblewrap and kernel
namespace/seccomp capabilities permitted by the host. Capability failures remain
explicit; the userspace baseline does not imply that every kernel or container
security policy supports sandboxing. Acceptance records the actual host kernel.

The installer selects the requested release bundle for the current supported CPU target,
verifies its release checksum, installs immutable product resources, and activates a stable
launcher.

Choose one command. The first opens a menu. The others select the product directly.

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --tui
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --worker
```

For a new Worker, sign in and open **Computers → Connect a computer → Generate Worker command**.
Paste the code at the hidden prompt or run the generated command directly on your trusted computer.
The Worker connects to `https://agent.talos.love` under the account that issued the code.
Run `--worker` again without a code to upgrade and keep the same identity.

One-time setup is available for the public Talos management server only.
If setup times out or is interrupted, check your Computers list for an unused
registration before generating a new code. Retry in the same directory.
If you set `TALOS_HOME`, pass the same path on every upgrade.

The code works once within 10 minutes. A new code invalidates the previous one. Shell history
may retain the command. Keep both private and never run someone else's command since that
would let them run tasks on your computer.

Install as a regular user. The Worker starts immediately, survives terminal closure and restarts after exit.

- Linux requires an active systemd user manager and loginctl. The installer enables linger for startup at boot and operation after logout. Ask your administrator if local policy blocks this. Check `systemctl --user status talos-worker.service`.
- macOS uses a per-user LaunchAgent. It starts at login and stops at logout. Check `launchctl print gui/$(id -u)/love.talos.worker`.

The installed Worker defaults to `TALOS_HOME=$HOME/.talos-worker`. An explicit
`TALOS_HOME` takes precedence. Use a dedicated home for each Worker. Enrollment
refuses to replace an existing identity. It stores the registration credential in
`conf/` with mode 0600. The native package supports ACP adapters installed
on that computer. It does not include a managed browser or third-party adapters.

Install a specific TUI version:

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh \
  | sh -s -- --tui --version 0.1.7
```

Install a local release bundle without network access or `curl`. Keep the original
`Talos-TUI-<version>-<platform>-<arch>.tar.gz` filename and its release
`checksums.txt` in the same directory:

```bash
sh install.sh --tui --package ./Talos-TUI-0.1.12-linux-arm64.tar.gz
```

The installer derives the version from the filename and checks the current platform,
architecture, checksum and bundle contents. If `--version` or `TALOS_VERSION` is
provided, it must match. A local repeat installation verifies the supplied archive
again and rejects different contents for an already installed version. The local
mode uses the same installation directories and launcher as online installation.
For a Worker release, replace `--tui` with `--worker` and use
`Talos-Worker-<version>-<platform>-<arch>.tar.gz` for local installation. First-time enrollment requires network access.
It does not change the binary's system-library requirements.

Default paths:

```text
~/.local/share/talos/versions/<version>-<platform>-<arch>
~/.local/share/talos/current
~/.local/bin/talos
~/.local/share/talos/worker/versions/<version>-<platform>-<arch>
~/.local/share/talos/worker/current
~/.local/bin/talos-worker
```

The TUI and Worker can be upgraded independently. The Worker always uses
the `worker/` subdirectory of the installation root.
Override installation paths with absolute `TALOS_INSTALL_ROOT` and `TALOS_BIN_DIR` values.
Reinstalling the same verified version is idempotent and reports that it is already installed.
TUI installation alone leaves `$TALOS_HOME` and `~/.talos` intact. Talos startup owns
config upgrades, runtime migrations, databases, logs, and workspaces.

Run the offline installer tests with:

```bash
deploy/install/tests/install_test.sh
```

`release_assets_test.sh` additionally verifies and installs from the fully assembled three-platform
release asset directory. The release workflow runs it after generating the final checksum manifest.

Run native and available Docker acceptance paths with:

```bash
just e2e-group 15_tui_install
```

Docker validates Linux only. macOS bundles must run on a native macOS host or GitHub-hosted
macOS runner.
