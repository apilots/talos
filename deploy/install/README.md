# Talos TUI, Server, and Connections installer

[Chinese](README_zh.md)

Current TUI and Connections releases support Linux AMD64/ARM64 and macOS Apple Silicon (ARM64).
Server bundles target Linux AMD64/ARM64. macOS Intel builds and native CI installation are
disabled; the installer can still select older Intel bundles by explicit version when those
assets exist.

Portable Linux builds use one package per architecture, with a Debian 12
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

After installation, `talos` and `talos exec` can run on their own.
Management commands such as `talos status` require a running, signed-in host
in the same Talos Home or an [explicit Gateway and user token](../../talos-rs/apps/tui/README.md#migration-for-existing-scripts).

The first command installs TUI without prompting. Use the other commands to install Server or Connections.

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://talos.love/install.sh | sh
curl --proto '=https' --tlsv1.2 -fsSL https://talos.love/install.sh | sh -s -- --server
curl --proto '=https' --tlsv1.2 -fsSL https://talos.love/install.sh | sh -s -- --connections
```

Install a specific TUI version:

```bash
curl --proto '=https' --tlsv1.2 -fsSL \
  https://talos.love/install.sh \
  | sh -s -- --version 0.1.24
```

Install a local release bundle without network access or `curl`. Keep the original
`Talos-<TUI|Server|Connections>-<version>-<platform>-<arch>.tar.gz` filename and its release
`checksums.txt` in the same directory:

```bash
sh install.sh --package ./Talos-TUI-0.1.24-linux-arm64.tar.gz
sh install.sh --server --package ./Talos-Server-0.1.24-linux-arm64.tar.gz
sh install.sh --connections --package ./Talos-Connections-0.1.24-linux-arm64.tar.gz
```

The installer derives the version from the filename and checks the current platform,
architecture, checksum and bundle contents. If `--version` or `TALOS_VERSION` is
provided, it must match. A local repeat installation verifies the supplied archive
again and rejects different contents for an already installed version. The local
mode uses the same installation directories and launcher as online installation.
It does not change the binary's system-library requirements.

Default paths:

```text
~/.local/share/talos/versions/<version>-<platform>-<arch>
~/.local/share/talos/current
~/.local/bin/talos

~/.local/share/talos/server/versions/<version>-<platform>-<arch>
~/.local/share/talos/server/current
~/.local/bin/talos-server

~/.local/share/talos/connections/versions/<version>-<platform>-<arch>
~/.local/share/talos/connections/current
~/.local/bin/talos-connections
```

TUI, Server, and Connections can be upgraded independently under the installation root.
Override installation paths with absolute `TALOS_INSTALL_ROOT` and `TALOS_BIN_DIR` values.
Reinstalling the same verified version is idempotent and reports that it is already installed.
Installation alone leaves `$TALOS_HOME` and `~/.talos` intact. Talos startup owns
config upgrades, runtime migrations, databases, logs, and workspaces.

Run the offline installer tests with:

```bash
deploy/install/tests/install_test.sh
```

`release_assets_test.sh` additionally verifies and installs from the fully assembled
release asset directory. The release workflow runs it after generating the final checksum manifest.

Run native and available Docker acceptance paths with:

```bash
just e2e-group 15_tui_install
```

Docker validates Linux only. macOS bundles must run on a native macOS host or GitHub-hosted
macOS runner.
