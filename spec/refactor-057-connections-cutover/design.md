# Connections cutover and one-time local upgrade

Status: draft · [Registry](../REGISTRY.md) · [Architecture](../refactor-056-server-worker-boundary/design.md)

Working base [2adfe0566](https://github.com/apilots/talos/commit/2adfe0566ca7e366ade4b7cb6cb353dffe104a26) on origin/main. The proposed release is 0.1.24 following 0.1.23. Recheck versions and installed homes before execution. This spec defines future changes only. Release, deployment and writes to installed homes require separate authorization.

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

Add **conf/talos-connections.yaml** as a separate source template and runtime filename. The following is the proposed production shape, not an existing executable configuration.

```yaml
gateway:
  host: 0.0.0.0
  port: 8080
  auth: true
cloud:
  api_base_url: https://api.talos.love
  web_base_url: https://cloud.talos.love
  auth:
    introspection_cache_ttl_seconds: 300
connections:
  base_url: https://connections.talos.love
  allowed_origins: []
  trust_forwarded_proto: false
```

- A dedicated typed loader in the existing config crate reads an explicit Connections-only file override, proposed `TALOS_CONNECTIONS_CONFIG`, otherwise `$TALOS_HOME/conf/talos-connections.yaml`. Seed a missing default from the packaged template only on first use. An invalid explicit path fails startup. No product template refresh, product config upgrade or fallback to `talos.yaml` or `TALOS_CONFIG`. Product binaries ignore the Connections file. Do not introduce another crate.
- Require authentication. Bind the container through a loopback-only published port behind TLS. Use the canonical public origin for callbacks, origin comparison and externally advertised links. Normalize scheme, host and effective port once, preserving explicit ports. Default to same-origin browser access. Allow extra origins explicitly. Trust forwarded protocol only behind a proxy that overwrites client-supplied headers and isolates the upstream.
- Remove duplicate public-origin inputs in the [entrypoint](../../talos-rs/bin/talos-connections/src/main.rs), including CLI and environment switches, in the same change as launch scripts and tests. Keep one persisted origin. The hosted service uses only connection-plane storage at `data/talos-connections.db`, Auth, directory, Relay, tickets and static Web UI. No provider configuration, product migrations, runner credentials or workspace initialization.
- Update both image builds, Linux packages, install scripts, Compose, Kubernetes, reverse proxies, smoke fixtures, generated schemas, config validation and documentation together. [Connections Dockerfile](../../build/connections/Dockerfile) currently copies the entire production product template. The [Server image](../../build/server/Dockerfile) ships both binaries and must include both distinct templates. Test each binary with both templates present, each with only its own template and the installed override path. Keep the same home layout across deployment products.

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

Use an isolated, operator-run importer in [talos-upgrade](../../talos-rs/crates/app/talos-upgrade/src/lib.rs) for the inventoried 0.1.23 homes only. Run it offline before starting new binaries. Keep it outside normal startup and installer paths. Retire the importer after the approved homes have been converted and accepted. Keep the [legacy guard](../../talos-rs/crates/app/talos-upgrade/src/guard.rs) for accidental use of an old home.

The MVP supports only the new schema, origin and keys. No migration chain, old domain alias, legacy API, dual reads or writes, historical reader, old database fallback or remote Worker runtime. Fresh installs require no upgrade tooling. Rollback restores the whole old installation.

1. **Inventory and lock.** Resolve Desktop, CLI/TUI, Server, custom home and config overrides, launchers and mounts. Record versions, symlinks and real paths. Stop all writers sharing the home, drain Turns and suspend scheduling. Obtain exclusive client and migration locks. Check free space for original, verified backup, staging, WAL and indexes. Pin old installers and disable automatic client upgrades during the window.
2. **Back up.** Capture both SQLite databases with committed WAL contents, execution history, files, uploads, workspaces, worktrees, external workspace paths, memory, skills, plugins, provider state, credentials, YAML and upgrade state. Use SQLite-consistent backups and filesystem snapshots under the same write freeze. Store a protected manifest with checksums, permissions and restore destinations. Verify a restore into an isolated home before proceeding. Avoid copying keychain secrets into reports.
3. **Stage.** Build a sibling home on the same filesystem from the new baseline schema. Keep staged processes offline and schedulers disabled. Convert configuration first. Build stable mappings for owners, Projects, Session keys, actual Agent definitions, Provider choices and paths. Ordinary Sessions select Provider/model. Dedicated Sessions retain Agent binding. Never infer an Agent solely from a synthetic identifier. Keep child, automation, fork and worktree relationships. Verify file content and authorization before linking.
4. **Import.** Use the execution journal for verified execution facts and product records for authorized metadata and additional history. Reconcile generations, Turn and event identities, ordering, cursors, attachments, tool results, usage, queue state, ACP bindings and checkpoints. Compare projection fingerprints and settlement evidence. No double billing or duplicate automation dispatch. Keep uncertain cleanup fenced. Rebuild derived indexes from verified facts.
5. **Classify every Session.** Permit continuation only with verified ownership, usable target, workspace and sufficient execution state. Import recoverable history using only the new native representation when authorized. For data that cannot be represented safely, report counts and reasons and preserve the source in the offline backup pending an explicit decision. No extra runtime mode or UI. Never silently rebind a missing Computer. Unresolved records require a per-key disposition and maintainer sign-off. Preserve retired tombstones. Never silently omit rows with zero counters.
6. **Verify and switch.** Reconcile every source key, attachment and event to an imported, deduplicated, retired or explicitly archived outcome. Require zero unexplained omissions. Run integrity and foreign key checks, repeat the dry run and compare outcomes. Rebuild staging from the untouched snapshot on failure. Exchange verified directories under the exclusive lock with a documented restore path. Reopen the new home before committing the upgrade marker. Preserve the old home intact.
7. **Activate once.** Start one owner, reauthenticate and register, verify access, then start other clients on the shared home. Resume scheduling only after validating pending work. A second launch must reuse completed state without duplicate enrollment, events or jobs. Never run mixed binary generations against one writable home.

## 4. Hosted replacement

Keep Cloud identity at api.talos.love and the account UI at cloud.talos.love. Serve the packaged Web UI, Computer directory, enrollment, leases, OAuth callbacks, previews, desktop tickets and WSS Relay at https://connections.talos.love. Desktop app-server and self-hosted talos-server connect outbound. Requests enter Gateway on the target Computer. Service authorizes access and owns execution and persistence. Replies and events follow the same boundary back. Keep the standalone local Web/API path. Do not restore Managed Talo, Channel or distributed RPC.

| Preparation | Required result |
| --- | --- |
| Deployment unit | Add deploy/docker/talos-connections with Compose, environment example, minimal config and operator instructions. Use the dedicated ghcr.io/apilots/talos-connections image pinned by validated digest. The existing Server Compose launches a different product. |
| State | Start one instance with a fresh volume mounted at the existing /home/talos/.talos path. Use the image user and independent backups of data/talos-connections.db including committed WAL data. Keep Cloud accounts intact. Do not import old Server business tables, Worker registrations, projections or Talo machines. Freeze and snapshot old storage before replacement. |
| Network | Provision DNS, certificate, firewall and a distinct loopback upstream. Set the canonical origin in the service file. Update proxy rules, Cloud return URLs, OAuth provider registrations, preview links and desktop links. Preserve Host including ports, forward WS upgrades and disable SSE buffering, caching and compression. |
| Cutover | Stage the exact candidate privately. Validate the new endpoint before redirecting client distribution. Stop legacy writers, retain their configuration and volumes offline, enable the new virtual host and retire the old public route. No HTTP redirect or forwarding of old tokens. |
| Operations | Record release SHA, image digests, config and volume hashes, backup locations and operator. Observe auth errors, lease renewals, reconnects, stream interruptions, disk and SQLite health. Exclude secrets and message contents from logs. |

Update the [deployment runbook](../../deploy/TALOS_CLOUD_DEPLOY.md), [Nginx example](../../deploy/nginx/talos.conf.example) and [Caddy example](../../deploy/caddy/Caddyfile.example). Keep Server install and smoke tests separate. A new instance must return service identity talos-connections and auth enabled at /health. A 200 alone is insufficient.

## 5. Implementation and release order

| Phase | Work | Exit gate |
| --- | --- | --- |
| 1 | Freeze the new keys and two file contracts. In parallel inventory real homes, reconcile unmatched histories and prepare isolated deployment resources. | Approved mappings and source inventory. No live changes. |
| 2 | Implement config and packaging, the offline importer and dedicated deployment unit in parallel against phase 1. | Generated resources and install packages agree. Only new keys and filenames are used. |
| 3 | Rehearse migration and restore on private copies under isolated .tmp roots. Stage a disposable Connections instance with official QA login. | Signed-off reconciliation, validated restore and acceptance evidence below. |
| 4 | Follow the [release workflow](../../docs/development/RELEASE.md). Verify previous tag ancestry. Land the dedicated formal version commit on main, run the release version check, branch release-0.1.24 at that SHA and pass candidate gates. | Exact candidate SHA, run, attempt, lock and reviewed notes recorded. No unrelated changes in the version commit. |
| 5 | With publication and deployment authorization, coordinate a maintenance window. Hold automatic client updates. Publish the verified artifacts, verify digests and deploy Connections. If publication exposes automatic updates immediately, arrange rollout control or validate the new origin before publication. | Public HTTPS, real WSS and owner-directed product operations pass before distributing clients. |
| 6 | Migrate one approved home at a time with old clients stopped. Validate Desktop and CLI together before enabling normal use. | Per-home reconciliation and functional sign-off. No remaining unapproved data decisions. |
| 7 | Release the update hold, observe service health, archive exact release notes, advance main to the next snapshot and retire temporary migration tooling. | Record rollback retention and a separate decision for disposal of old data. |

## 6. Acceptance evidence

Use positive, end-to-end scenarios. Keep existing repository gates enabled. Attach the tested version, platform, package digest, sanitized outcome and relevant screenshots. Prior PR checks establish a baseline only.

| Surface | Pass criterion |
| --- | --- |
| Configuration | Fresh product and Connections installs create their own files. In one isolated TALOS_HOME use different ports, start each product in turn and verify the intended origin, distinct log targets and unchanged checksums of the other product’s closed database and YAML. Restart Connections and confirm registrations persist in data/talos-connections.db. Development, benchmark and private deployments retain their selected endpoints. |
| Installed data | All 479 source keys and six retired rows accounted for in the measured sample. Reconcile 12 Projects, two Automations, 94 parent links in the unmatched group, 22 counter-only cases and every event discrepancy. Per-home totals replace sample values on other installations. |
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
