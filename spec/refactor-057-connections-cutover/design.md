# Connections cutover and one-time local upgrade

Status: active · [Registry](../REGISTRY.md) · [Architecture](../archive/2026/refactor-056-server-worker-boundary/design.md)

Working base [7a33b7d8e](https://github.com/apilots/talos/commit/7a33b7d8e29bc33580f99ca8d7a32a505b55d1f9) on origin/main. The proposed release is 0.1.24 following 0.1.23. Recheck versions and installed homes before execution. This change prepares the release without starting the cutover. Release, deployment and writes to installed homes require separate authorization.

## Decision

Replace the hosted Talos Server at agent.talos.love with Talos Connections at connections.talos.love. Keep standalone Server as a supported user product. Give Connections its own `conf/talos-connections.yaml` and `data/talos-connections.db` within the standard Talos home. Use `connections.base_url` everywhere for the Connections origin. Convert only the inventoried installations in a one-time offline operation. Keep legacy reads out of the runtime.

**Release is blocked** until the migration handles both databases, reconciles every Session and proves rollback on a copy. A successful build or fresh install cannot establish upgrade safety.

## 1. Evidence before migration

Read-only inventory of one default macOS home on 2026-12-26. Only aggregates belong here. No content, credentials, real identities or device names belong in Git. Desktop and CLI/TUI were 0.1.23. The Homebrew path resolves to the same CLI launcher. Both packaged templates and the active default config contained the retired origin. Inventory other installations, overrides, services and volumes separately. Count distinct resolved homes independently from installed binaries.

The product database contains 479 distinct Session keys and 12 Projects. The execution database contains 140 Sessions, including six retired rows with no matching product Session. The execution database also has two Automation definitions. The 134 active execution records match 134 product Sessions. Here active means non-retired, with zero in-flight Turn IDs at inspection. The remaining **345 product Sessions** have no matching execution row. Joining on the numeric product row ID incorrectly matches zero.

### Provenance of the 345

Group by the recorded execution node, presence of product events and exact Sync event mapping. The entry surface is a separate dimension. A Sync map establishes an association, not the direction of data transfer or original authorship.

| Recorded origin and available evidence | Sessions | Positive message count | Product events | Initial disposition |
| --- | ---: | ---: | ---: | --- |
| Embedded, Sync-mapped history | 224 | 209 | 488,906 | Materialize verified history once |
| Embedded, history without Sync mapping | 74 | 70 | 29,155 | Read product events directly |
| Embedded, counters only | 22 | 22 | 0 | Preserve metadata and investigate recovery |
| Other nodes, Sync-mapped history | 25 | 22 | 10,741 | Recover verified content without restoring remote execution |
| Total | 345 | 323 | 528,802 | One recorded outcome per source key |

| Entry surface | Embedded | Other nodes | Total | Positive message count |
| --- | ---: | ---: | ---: | ---: |
| CLI | 117 | 3 | 120 | 115 |
| Desktop | 25 | 13 | 38 | 36 |
| HTTP | 60 | 9 | 69 | 66 |
| System | 118 | 0 | 118 | 106 |

- The 320 embedded rows span five user IDs. Of these, 164 have a projection cursor with offset zero. None of the 345 has a positive projection cursor. The 134 matched rows all have positive cursors. An embedded label cannot prove that the current machine can resume a historical Turn.
- All 94 nonempty parent references resolve within the same product owner. Four reference parents in the 134 matched group. Resolve parent, child, fork and project references after constructing the complete ID map. Empty strings are absent references.
- The 25 other rows span 11 node IDs absent from the current node directory. Owner-matched deletion records explain 23 rows across nine nodes. Two rows across two nodes have no deletion proof. The live managed-worker table is empty. No evidence justifies classifying all 25 as deleted Talo data.
- The 249 mapped Sessions have 499,647 distinct matching local event sequences. Adding the Sync map as a second event source would duplicate history. Of the 323 rows with product events, 22 have zero message count. They are distinct from the 22 counter-only rows.
- The counter-only rows all report system/system, two messages each, one owner, no nonempty parent or project, created May 21 through June 7, 2026 UTC. Filename matching found no Session keys in local execution history, Session heads or recovered files. This search cannot rule out other backups. Check historical snapshots, prior homes, Sync exports and retained source volumes by owner, key and generation. Report recovered content separately from counters. If recovery fails, preserve the rows and require an explicit disposition before switching homes. Never synthesize the 44 indicated messages.
- The 134 matched rows have 393,051 product events versus 379,109 execution projections. Reconcile the 13,942 difference by event identity and purpose. Never concatenate logs or discard the difference. Keep six retired execution rows retired and account for them separately.

### Reproducible preflight

Use read-only SQLite handles for both databases. Freeze writers and repeat on a consistent backup before migration. This diagnostic query assumes the execution database is attached read-only as `execdb`. It uses the 0.1.23 product schema only.

```sql
WITH history AS (
  SELECT session_id, count(*) AS events FROM agent_events GROUP BY session_id
), mapped AS (
  SELECT m.session_id, count(DISTINCT e.event_seq) AS events
  FROM sync_event_map m JOIN agent_events e
    ON e.session_id = m.session_id AND e.event_seq = m.local_event_seq
  GROUP BY m.session_id
)
SELECT s.execution_node_id = 'embedded' AS embedded,
       h.events IS NOT NULL AS has_history,
       m.events IS NOT NULL AS has_mapping,
       count(*) AS sessions, sum(s.message_count > 0) AS with_messages,
       sum(coalesce(h.events, 0)) AS events,
       sum(coalesce(m.events, 0)) AS mapped_events
FROM main.sessions s
LEFT JOIN execdb.sessions x ON x.session_id = s.session_key
LEFT JOIN history h ON h.session_id = s.session_key
LEFT JOIN mapped m ON m.session_id = s.session_key
WHERE x.session_id IS NULL
GROUP BY 1, 2, 3;
```

The aggregate snapshot is a rehearsal baseline. Recompute it per home. A Session key match still requires owner, workspace, binding and generation validation before combining data. Current evidence explains recorded origins and availability. The original reason each execution row is absent remains unproven.

## 2. Configuration contract

### Product clients and execution hosts

Maintain [prod](../../conf/talos-prod.yaml), [dev](../../conf/talos-dev.yaml) and [bench](../../conf/talos-bench.yaml) as product source profiles. The [default](../../conf/talos.yaml) currently differs from prod by one comment. Package the selected profile as `conf/talos.yaml`. Preserve source-checkout startup by resolving the production template explicitly before removing the duplicate. Never overwrite a user's live file during packaging.

Proposed excerpt for Desktop and Server using the official deployment:

```yaml
cloud:
  api_base_url: https://api.talos.love
  web_base_url: https://cloud.talos.love
connections:
  base_url: https://connections.talos.love
  trusted_ca_file: null
  registration: null
```

Keep existing product settings for Gateway, Agent, LLM, Workspace, storage and tools. Dev and bench retain their local HTTPS origin at port 9210. A standalone Server must still start and execute locally without registering.

### Standard Talos home

Reuse [TalosPaths](../../talos-rs/crates/infra/config/src/paths.rs) and the existing home resolution order, including `TALOS_HOME`, the application override and the default `~/.talos`. Keep the same directory names, resource discovery, permissions and environment conventions. No new home variable or parallel root. Derive product-specific filenames from the resolved paths.

```text
$TALOS_HOME/                         # default ~/.talos
  .env
  conf/
    talos.yaml                       # Desktop, CLI/TUI and Server
    talos.yaml.template
    talos-connections.yaml           # Connections
    talos-connections.yaml.template  # Connections template when materialized
  data/
    talos.db                         # product state
    talos-connections.db             # directory, leases and connection state
  logs/
    talos.log
    talos-connections.log            # when file logging is enabled
```

This shows possible coexistence. Each binary creates and opens only its own resources. Use separate config locks, SQLite sidecars and backups. The Connections entrypoint currently opens `connections.db`. Replace that basename in the entrypoint, packaging checks, test fixtures, backup instructions and runbooks. Connections has not shipped. Start with a fresh database and provide no old-name probe, rename or fallback. The local product importer must leave Connections files untouched.

### Independent Connections service

Use [the dedicated template](../../conf/talos-connections.yaml) for production. Its runtime filename is also `conf/talos-connections.yaml`.

```yaml
gateway:
  host: 0.0.0.0
  port: 8080
  auth: true
timezone: UTC
logging:
  level: info
  format: text
  stdout: true
  upstream_request_id: true
  target_levels: {}
  rotation:
    max_bytes: 20971520
    max_files: 5
cloud:
  api_base_url: https://api.talos.love
  web_base_url: https://cloud.talos.love
  auth:
    introspection_cache_ttl_seconds: 120
connections:
  base_url: https://connections.talos.love
  preview_base_url: https://preview.talos.love
  allowed_origins: []
  trust_forwarded_proto: false
```

- A dedicated typed loader in the existing config crate reads an explicit Connections-only file override, `TALOS_CONNECTIONS_CONFIG`, otherwise `$TALOS_HOME/conf/talos-connections.yaml`. Seed a missing default from the packaged template only on first use. An invalid explicit path fails startup. No product template refresh, product config upgrade or fallback to `talos.yaml` or `TALOS_CONFIG`. Product binaries ignore the Connections file. Do not introduce another crate.
- Require authentication. Bind the container through a loopback-only published port behind TLS. Use the canonical public origin for callbacks, origin comparison and externally advertised links. Only the canonical origin and explicit allowed origins authorize ordinary browser requests. Normalize scheme, host and effective port once, preserving explicit ports. Default to same-origin browser access. Allow extra origins explicitly. Trust forwarded protocol only behind a proxy that overwrites client-supplied headers and isolates the upstream.
- Validate `connections.preview_base_url` with the existing dedicated HTTP(S) domain origin rules: no credentials, path, query or fragment; require wildcard DNS/TLS and isolate preview hosts from the canonical service host. Route preview requests by the existing strict preview host matcher. Keep preview origins outside the normal CORS allowlist. Provision wildcard DNS and TLS for `*.preview.talos.love` before accepting the hosted release. Forward the original Host and complete request path to Connections. A private deployment can omit the preview origin if it does not serve browser previews.
- Open HTML in the right-hand preview panel, with the existing source toggle and inline errors. Keep the rendered document and source free of explanatory banners. Verify a linked stylesheet, script and image via the same preview host, including root-relative paths. Check Web independently of Desktop because the native protocol can mask a missing wildcard proxy.
- Load root `timezone` and `logging` from the Connections file at startup. Validate timezone with the existing parser and derive the default file target as `logs/talos-connections.log`; preserve explicit logging options and isolate rotation. Wire the positive `cloud.auth.introspection_cache_ttl_seconds` into Cloud authentication caching, bounded by token validity and the 120-second authorization proof lifetime; expire entries and do not cache failed introspection.
- Remove duplicate public-origin inputs in the [entrypoint](../../talos-rs/bin/talos-connections/src/main.rs), including CLI and environment switches, in the same change as launch scripts and tests. Keep one persisted origin. The hosted service uses only connection-plane storage at `data/talos-connections.db`, Auth, directory, Relay, tickets and static Web UI. No provider configuration, product migrations, runner credentials or workspace initialization.
- Update both image builds, Linux packages, install scripts, Compose, Kubernetes, reverse proxies, smoke fixtures, generated schemas, config validation and documentation together. [Connections Dockerfile](../../build/connections/Dockerfile) currently copies the entire production product template. The [Server image](../../build/server/Dockerfile) ships both binaries and must include both distinct templates. Test each binary with both templates present, each with only its own template and the installed override path. Keep the same home layout across deployment products. Include the Connections template in native archives and verify it in install and release artifact checks; update direct template copies in PR E2E. Health probes must check both service identity and auth_enabled, not just HTTP status. Use no product auth cache or upgrade state for Connections. Exercise full startup on a disposable legacy home and compare its file inventory and checksums before and after the guard.

### One-time key conversion

| Legacy input | Target and rule |
| --- | --- |
| `cloud.agent_base_url` | `connections.base_url`. Convert only the exact normalized official HTTPS origin agent.talos.love to connections.talos.love. Preserve private origins, non-default ports and development endpoints. Record conflicting settings for resolution. |
| `cloud.agent_trusted_ca_file` | `connections.trusted_ca_file` for the corresponding endpoint. Validate the trust chain after any origin change. |
| `agent_node.runner` | `connections.registration` for valid same-issuer registrations. Keep node ID, protected credential reference and an immutable issuer association independent of the configured destination. |
| `runner.control_plane_endpoint`, `runner.connections_endpoint`, runner CA | Source evidence for issuer and trust validation. Collapse equivalent settings. Never forward old credentials to a new issuer. On official cutover archive the old registration securely and re-enroll after sign-in. Keep local Session ownership independent of the new node ID. |
| `runner.transport`, embedded Worker and control-plane flags, `talos.worker`, old Server runtime timers, Channels | Retire obsolete settings and comments. Archive source values privately. Keep unrelated custom settings, model secrets, workspace paths and permissions intact. |

Use a single outbound WSS transport. Clean Worker RPC comments in all profiles and deployment examples. Update [runner packaging](../../build/runtime/runner.yaml), [Cloud config](../../talos-rs/crates/infra/config/src/domains/cloud.rs), [node registration](../../talos-rs/crates/infra/config/src/domains/agent_node.rs), enrollment, proxy, callbacks and Desktop endpoint discovery. Keep wire names such as `connectionsEndpoint` where the protocol requires them. No legacy aliases in business code.

## 3. Upgrade transaction per home

Run the read-only legacy guard for product binaries immediately after resolving paths, before logging initialization, client access, template refresh, config upgrades, upgrade-state writes or opening SQLite for writes. Apply this ordering to every product entrypoint. Independent Connections never opens or inspects the product database. Detect old product homes without parsing them as the new config. Reject an unconverted home with an actionable error and zero writes. Remove runtime legacy key rewriting. The guard is a startup boundary only; conversion runs exclusively offline.

Use an isolated, operator-run importer in [talos-upgrade](../../talos-rs/crates/app/talos-upgrade/src/lib.rs) for the inventoried 0.1.23 homes only. Run it offline before starting new binaries. Keep it outside normal startup and installer paths. Retire the importer after the approved homes have been converted and accepted. Keep the [legacy guard](../../talos-rs/crates/app/talos-upgrade/src/guard.rs) for accidental use of an old home.

The MVP supports only the new schema, origin and keys. No migration chain, old domain alias, legacy API, dual reads or writes, historical reader, old database fallback or remote Worker runtime. Fresh installs require no upgrade tooling. Rollback restores the whole old installation.

1. **Inventory and lock.** Resolve Desktop, CLI/TUI, Server, custom home and config overrides, launchers and mounts. Record versions, symlinks and real paths. Stop all writers sharing the home, drain Turns and suspend scheduling. Obtain the existing `upgrades/clients.lock` exclusively plus the migration lock; hold both through the switch. Check free space for original, verified backup, staging, WAL and indexes. Pin old installers and disable automatic client upgrades during the window.
2. **Back up.** Capture both SQLite databases with committed WAL contents, execution history, files, uploads, workspaces, worktrees, external workspace paths, memory, skills, plugins, provider state, credentials, YAML and upgrade state. Use SQLite-consistent backups and filesystem snapshots under the same write freeze. Store a protected manifest with checksums, permissions and restore destinations. Verify a restore into an isolated home before proceeding. Avoid copying keychain secrets into reports.
3. **Stage.** Build a sibling home on the same filesystem from the new baseline schema. Keep staged processes offline and schedulers disabled. Convert configuration first. Build stable mappings for owners, Projects, Session keys, actual Agent definitions, Provider choices and paths. Ordinary Sessions select Provider/model. Dedicated Sessions retain Agent binding. Never infer an Agent solely from a synthetic identifier. Keep child, automation, fork and worktree relationships. Verify file content and authorization before linking.
4. **Import.** Use the execution journal for verified execution facts and product records for authorized metadata and additional history. Reconcile generations, Turn and event identities, ordering, cursors, attachments, tool results, usage, queue state, ACP bindings and checkpoints. Compare projection fingerprints and settlement evidence. No double billing or duplicate automation dispatch. Keep uncertain cleanup fenced. Rebuild derived indexes from verified facts.
5. **Classify every Session.** Permit continuation only with verified ownership, usable target, workspace and sufficient execution state. Import recoverable history using only the new native representation when authorized. For data that cannot be represented safely, report counts and reasons and preserve the source in the offline backup pending an explicit decision. No extra runtime mode or UI. Never silently rebind a missing Computer. Unresolved records require a per-key disposition and maintainer sign-off. Preserve ownerless retired records in the protected offline manifest and backup only. Never silently omit rows with zero counters.
6. **Verify and switch.** Reconcile every source key, attachment and event to an imported, deduplicated, retired or explicitly archived outcome. Require zero unexplained omissions. Run integrity and foreign key checks, repeat the dry run and compare outcomes. Rebuild staging from the untouched snapshot on failure. Exchange verified directories under the exclusive lock with a documented restore path. Reopen the new home before committing the upgrade marker. Preserve the old home intact.
7. **Activate once.** Start one owner, reauthenticate and register, verify access, then start other clients on the shared home. Resume scheduling only after validating pending work. A second launch must reuse completed state without duplicate enrollment, events or jobs. Never run mixed binary generations against one writable home.

### Source to target contract

Build and approve the per-key mapping manifest during inventory. Use the native store encoders and validators on staging; record source identity, target identity, evidence and disposition. The following rules govern the mapping:

| Source | Target and rule |
| --- | --- |
| Product owner, Session key, workspace, project | Preserve verified owner and stable Session key in `sessions`; map workspace and project explicitly. Build `projects` by owner and directory; resolve duplicates only with verified identity equivalence. Preserve titles, timestamps, pin and retirement state. |
| Execution journal and product `agent_events` | Prefer verified execution identities; reconcile product events by identity and fingerprint, including the 13,942 event difference in the sample. Write native TurnLog records using the store encoder and record byte ranges in `execution_events` with generation, turn, sequence, kind and message identity. Let `append_timeline` populate ordinary timeline entries; map verified notices to timeline notices. Advance `log_end` and delivered offsets only to verified boundaries. Do not duplicate Sync-mapped events. |
| Product history without executable evidence | Materialize only verified, representable messages in native history records; set `read_only=1` and never fabricate admissions, turns or settlement. Use stable import identities only where the native format permits them; record their derivation and validate native decoding and history reads on the staged copy. If required identities or bodies cannot be established, retain source offline and require a per-key decision. Counter-only rows never generate messages. |
| Verified admissions, checkpoints, attachments and files | Restore native admissions, checkpoints, bindings and file references only with validated owner, generation, content checksums and execution evidence. Reconcile cursors, usage and settlement; otherwise keep history read-only or archive the unresolved source. Rebuild derived indexes from accepted records. |
| Parent and fork references | Resolve after all Session keys are mapped. A verified fork maps to `forked_from_session_id` and `forked_at_turn_id` with a proven boundary. A verified child maps to `child_sessions` and `child_tree_owners` with actual root, agent path, parent JSON and ownership; enforce root/path uniqueness. A generic parent link alone proves neither; missing boundary or path requires a decision, never an invented value. |
| Provider, source and Agent binding | Map verified provider kind to `kernel`, `codex`, `antigravity`, `pi` or `claude`; preserve provider/model selection and actual Agent bindings separately. Map recorded entry surface to allowed `source_type` and `source_provider` values using proven provenance (CLI/cli, Desktop/sdk, HTTP/http, WS/websocket, System/system). Unrecognized or ambiguous values require resolution. |
| Automation definitions and sessions | Create `automation_sessions` first with verified owner, coordinator and context JSON; insert `automation_definitions` with matching body id/sessionId, kind, status and activation identities. Preserve pending/cleared state and reconcile dispatch evidence before enabling scheduling. |
| Six retired execution rows without product owners | Retain only in the protected offline backup and manifest as retired, with source keys and reason. Do not insert ownerless sessions or invent required fields. Account for their events separately; no runtime visibility or execution. |
| Unknown or conflicting source evidence | List exact source keys and missing evidence in the private manifest. Require maintainer disposition before switching; preserve the source offline. No guessed values or new runtime history mode. |

## 4. Hosted replacement

Keep Cloud identity at api.talos.love and the account UI at cloud.talos.love. Serve the packaged Web UI, Computer directory, enrollment, leases, OAuth callbacks, previews, desktop tickets and WSS Relay at https://connections.talos.love. Desktop app-server and self-hosted talos-server connect outbound. Requests enter Gateway on the target Computer. Service authorizes access and owns execution and persistence. Replies and events follow the same boundary back. Keep the standalone local Web/API path. Do not restore Managed Talo, Channel or distributed RPC.

| Preparation | Required result |
| --- | --- |
| Deployment unit | Add deploy/docker/talos-connections with Compose, environment example, minimal config and operator instructions. Use the dedicated ghcr.io/apilots/talos-connections image pinned by validated digest. Require a digest environment variable in Compose with no version default (validate the full image digest before deployment). The existing Server Compose launches a different product. |
| State | Start one instance with a fresh volume mounted at the existing /home/talos/.talos path. Use the image user and independent backups of data/talos-connections.db including committed WAL data. Keep Cloud accounts intact. Do not import old Server business tables, Worker registrations, projections or Talo machines. Freeze and snapshot old storage before replacement. |
| Network | Provision DNS, certificate, firewall and a distinct loopback upstream. Set the canonical origin in the service file. Update proxy rules, Cloud return URLs, OAuth provider registrations, preview links and desktop links. Preserve Host including ports, forward WS upgrades and disable SSE buffering, caching and compression. |
| Cutover | Stage the exact candidate privately. Validate the new endpoint before directing production traffic to it. Stop legacy writers, retain their configuration and volumes offline, enable the new virtual host and retire the old public route. No HTTP redirect or forwarding of old tokens. |
| Operations | Record release SHA, image digests, config and volume hashes, backup locations and operator. Observe auth errors, lease renewals, reconnects, stream interruptions, disk and SQLite health. Exclude secrets and message contents from logs. |

Update the [deployment runbook](../../deploy/TALOS_CLOUD_DEPLOY.md), [Nginx example](../../deploy/nginx/talos.conf.example) and [Caddy example](../../deploy/caddy/Caddyfile.example). Keep Server install and smoke tests separate. A new instance must return service identity talos-connections and auth enabled at /health. A 200 alone is insufficient.

## 5. Implementation and release order

| Phase | Work | Exit gate |
| --- | --- | --- |
| 1 | Freeze the new keys and two file contracts. In parallel inventory real homes, reconcile unmatched histories and prepare isolated deployment resources. | Approved mappings and source inventory. No live changes. |
| 2 | Implement config and packaging, the offline importer and dedicated deployment unit in parallel against phase 1. | Generated resources and install packages agree. Only new keys and filenames are used. |
| 3 | Rehearse migration and restore on private copies under isolated .tmp roots. Stage a disposable Connections instance with official QA login. | Signed-off reconciliation, validated restore and acceptance evidence below. |
| 4 | Follow the [release workflow](../../docs/development/RELEASE.md). Verify tag ancestry. Require the Compose image digest variable without a version default. Validate that variable in deployment tests before release. Keep the release version file allowlist unchanged because Compose has no version to advance. Branch at that SHA and pass candidate gates. | Exact candidate SHA, run, attempt, lock and reviewed notes recorded. |
| 5a | Release CI builds, verifies and publishes the approved version, installation archives, checksums, image manifests and update metadata. It has no deployment or production approval dependency. | Record the public release, exact SHA and multi-architecture image digests. |
| 5b | Download the published artifacts locally. Check the manifest, checksums, installation and isolated startup. Run the released Connections image by digest and exercise login, WSS, preview and rollback in isolation. | Record evidence against that exact release. A human decides whether to deploy. |
| 5c | Only after approval, follow the [cutover runbook](../../deploy/TALOS_CLOUD_DEPLOY.md#hosted-connections-cutover) and deploy the tested digest. | Verify production HTTPS, login, WSS and owner-directed operations. Roll back on failed acceptance. |
| 6 | Migrate one approved home at a time with old clients stopped. Validate Desktop and CLI together before enabling normal use. | Per-home reconciliation and functional sign-off. No remaining unapproved data decisions. |
| 7 | Observe service health, archive exact release notes, advance main to the next snapshot and retire temporary migration tooling. | Record rollback retention and a separate decision for disposal of old data. |

## 6. Acceptance evidence

Use positive, end-to-end scenarios. Keep existing repository gates enabled. Attach the tested version, platform, package digest, sanitized outcome and relevant screenshots. Prior PR checks establish a baseline only.

| Surface | Pass criterion |
| --- | --- |
| Configuration | Fresh product and Connections installs create their own files. In one isolated TALOS_HOME use different ports, start each product in turn and verify the intended origin, distinct log targets and unchanged checksums of the other product’s closed database and YAML. Verify no cross writes to auth, upgrades or logs; exercise dedicated wildcard preview routing, configured timezone and cache expiry. Restart Connections and confirm registrations persist in data/talos-connections.db. Development, benchmark and private deployments retain their selected endpoints. |
| Installed data | All 479 product keys and six offline retired rows accounted for in the measured sample. Reconcile 12 Projects, two Automations, 94 parent links in the unmatched group, 22 counter-only cases and every event discrepancy. Per-home totals replace sample values on other installations. |
| Local functionality | Open migrated history, continue a verified Session, send text, image and document, reload history, fork, use project/worktree files, run an Agent-specific Session and verify Provider/model choice. Exercise follow-up answers, cancellation and retry. |
| Shared home | Desktop and CLI/TUI see the same authorized data across restarts. Verify memory, skills, provider credentials, ACP session continuity where supported, and exactly one scheduled execution per due job. |
| Hosted service | Open the Web UI, complete official QA login, enroll Desktop and a separate Server, observe heartbeats, select each target, send a Turn, stream events and read/write a document through Relay. Confirm reconnection after planned restarts. |
| Remote features | Verify preview, file download, MCP OAuth completion, Browser MCP, remote desktop ticket and stream, and direct standalone Server use. Record both Linux image architectures and actual deployment architecture. |
| Recovery | Restore a copy of each prior home and the old service snapshot in isolation. Verify known conversations, attachment checksums, user access, version and configuration before approving cutover. |

## 7. Rollback and stop conditions

Stop rollout on unresolved source ownership, unexplained data loss, failed integrity checks, incorrect registration, failed Web/Relay acceptance or duplicate execution. Preserve diagnostics and suspend writes immediately.

- **Before switching** discard only disposable staging, keep originals intact and repeat offline from the verified backup.
- **Hosted cutover** halt updates and new enrollment, isolate the new endpoint and snapshot its database. Restore the previous image digest, original volume, environment, TLS and proxy/DNS configuration together. Verify the previous endpoint with the previous client. Leave Cloud identity data untouched.
- **Local upgrade** stop all new clients and schedulers, snapshot post-cutover changes, restore the matching old binaries, launcher links, entire home, external paths and protected settings. Verify access to the old home before resuming use. Never point old binaries at the new database.
- **After new writes** isolate both generations. Reconcile new records and registrations before restoring writable service. No automatic reverse conversion or silent loss. A published tag stays immutable. Follow the existing release recovery procedure for a corrected build.

Keep backups until explicit acceptance and disposal approval. The old service remains offline after successful cutover.
