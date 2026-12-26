# Packaged Browser integration

This group owns packaged Server browser/media integration. It is separate from
lightweight workspace tabs (22) and native Browser/MCP (20).

```bash
just e2e-group 23_browser_container
just e2e-case 23_browser_container/02_docker_server
```

| Case | Product journey | Assertions |
| --- | --- | --- |
| `02_docker_server` | Packaged anonymous Server → shared CLI/PTY TUI → model edit/add → restart → desktop viewing/control → embedded Browser MCP | Real RFB pixels and X11 key state prove anonymous viewing and input; release clears held input and permits an Agent task; disconnect suspends automation, clears input, and explicit resume permits another task. Each task performs seven real Browser actions and a File API screenshot. Model edits persist across a Server process restart; the TUI exercises DEL and Ctrl-H. Docker networking is disabled and model/page fixtures remain local. |

Case 02 uses the current standard Server image, built with
`docker build -f talos/build/server/Dockerfile -t talos-server:browser-e2e .`,
or selected through `TALOS_E2E_SERVER_IMAGE`. Its packaged stage consumes the
current-run binaries plus `talos-server`, the `talos` CLI and production WebUI
under `.release-product/webui/`. CI builds these inputs once and uses
`PRODUCT_STAGE=packaged` without recompiling Rust inside Docker. This case needs
only Docker, Python, PyYAML and the existing fixture's pinned `websockets` package
on the host. The case mounts that Python package read-only for its RFB viewer
and bind-mounts a Linux ELF `mockllm` binary read-only at `/fixture-bin/mockllm`
(`TALOS_E2E_MOCKLLM_BIN`); no test dependency or mock binary is added to the
production image. CI supplies the current-run Linux `mockllm` via
`TALOS_E2E_MOCKLLM_BIN`, while local runs without a Linux ELF override build
only the standalone `mockllm` BuildKit target in `talos-bench/runtime/build.Dockerfile`
without requiring a host Cargo build. The image supplies the
Browser runtime and pinned official MCP delivery. It validates a Server process
restart with the same home and the embedded local media route. Actual pixels and
state records are grouped under `scenarios/01-view`, `02-takeover`,
`03-release-agent` and `04-disconnect-recover` in the case report directory.

All profiles, endpoints and containers created by this case are disposable;
they must not attach to a user's interactive browser or retained review instance.

CI derives Server execution from the existing image requirements. Changes under
this scenario directory select the group; shared Browser fixture changes select
groups 20 and 23. These scenarios use deterministic loopback model/page fixtures
and real product/runtime boundaries. Provider-backed reasoning quality remains
separate local acceptance.
