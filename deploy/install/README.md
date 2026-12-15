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

Install the latest TUI (the default, equivalent to `--component tui`):

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh | sh
```

To connect a personal computer, sign in, open **Computers → Connect a computer**
and select **Generate Worker command**. Run your own command on the trusted
target computer. It installs the Worker, enrolls it under your account at
`https://agent.talos.love` and runs it in the foreground. Keep the terminal open.
Press Ctrl+C to stop and run `~/.local/bin/talos-worker` to reconnect with the
stored identity.

Keep the command private. It contains a single-use code valid for 10 minutes
and may be recorded in shell history. Generating another command invalidates
the previous code. Never run a command supplied by someone else, since that
would authorize their account to run tasks on this computer.

For installation or upgrades without enrollment, run

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/apilots/talos/releases/latest/download/install.sh | sh -s -- --component worker
~/.local/bin/talos-worker --version
```

The installed Worker defaults to `TALOS_HOME=$HOME/.talos-worker`. An explicit
`TALOS_HOME` takes precedence. Use a dedicated home for each Worker. Enrollment
refuses to replace an existing identity. It stores the registration credential in
`conf/` with mode 0600. The native package supports ACP adapters installed
on that computer. It does not include a managed browser or third-party adapters.

Install a specific TUI version:

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/apilots/talos/releases/latest/download/install.sh \
  | sh -s -- --version 0.1.7
```

Install a local release bundle without network access or `curl`. Keep the original
`Talos-TUI-<version>-<platform>-<arch>.tar.gz` filename and its release
`checksums.txt` in the same directory:

```bash
sh install.sh --package ./Talos-TUI-0.1.12-linux-arm64.tar.gz
```

The installer derives the version from the filename and checks the current platform,
architecture, checksum and bundle contents. If `--version` or `TALOS_VERSION` is
provided, it must match. A local repeat installation verifies the supplied archive
again and rejects different contents for an already installed version. The local
mode uses the same installation directories and launcher as online installation.
For a Worker release, add `--component worker` to either command and use
`Talos-Worker-<version>-<platform>-<arch>.tar.gz` for offline installation.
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
Installation alone leaves `$TALOS_HOME` and `~/.talos` intact. Talos startup owns
config upgrades, runtime migrations, databases, logs, and workspaces.

Run the offline installer tests with:

```bash
deploy/install/tests/install_test.sh
```

`release_assets_test.sh` additionally verifies and installs from the fully assembled three-platform
release asset directory. The release workflow runs it after generating the final checksum manifest.
The TUI installer checks Talos releases first and falls back to archived `talos-releases` assets
for versions that predate the migration.

Run native and available Docker acceptance paths with:

```bash
just e2e-group 15_tui_install
```

Docker validates Linux only. macOS bundles must run on a native macOS host or GitHub-hosted
macOS runner.
