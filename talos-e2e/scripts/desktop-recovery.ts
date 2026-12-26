/** Secretless public regression: real stdio authentication and backend replacement. */
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { connect as connectSocket, createServer as createSocket, type Socket } from "node:net";
import { createServer as createTlsServer, type Server as TlsServer } from "node:tls";
import { spawn, execFileSync } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { createInterface } from "node:readline";
import { randomUUID } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { AppProtocol, TalosApiError } from "../../talos-app/ts-sdk/packages/core/src/index";
import { createDesktopMainAppServerBridge, type DesktopMainAppServerBridge } from "../../talos-app/ts-sdk/packages/app-server/src/desktop-main";
import { DesktopAppServerController } from "../../talos-app/desktop/src/app-server-controller";

const home = process.env.TALOS_HOME!;
const user = { user_id: "recovery-owner", username: "recovery", email: "recovery@example.invalid", role: "user", type: "free", disabled: false, created_at: 1, updated_at: 1 };
const token = randomUUID();
let introspections = 0;
let cloudAvailable = true;
let accountReads = 0;
let completions = 0;
const events: AppProtocol.TimelineEvent[] = [];
const auth = createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) body += chunk;
  if (request.url === "/v1/me") {
    accountReads += 1;
    if (!cloudAvailable) { response.writeHead(503).end(); return; }
    if (request.headers.authorization !== `Bearer ${token}`) { response.writeHead(401).end(); return; }
    response.setHeader("content-type", "application/json");
    response.end(JSON.stringify({ ...user, status: "active", email_verified: true, set_password_required: false, created_at_ms: 1, updated_at_ms: 1 }));
    return;
  }
  if (request.url !== "/v1/auth/introspect") { response.writeHead(404).end(); return; }
  introspections += 1;
  if (!cloudAvailable) { response.writeHead(503).end(); return; }
  response.setHeader("content-type", "application/json");
  response.end(JSON.stringify({ active: JSON.parse(body).token === token,
    user: { ...user, status: "active" }, capabilities: { is_admin: false, role: "user", scopes: ["sessions:read", "sessions:write", "projects:read", "projects:write"] },
    entitlement: { can_use: true, plan: "free", reason: null }, expires_at_ms: null }));
});
await new Promise<void>((resolve) => auth.listen(0, "127.0.0.1", resolve));
let mockLlm: { url: string; close: () => Promise<void> } | undefined;
let controllerToClose: DesktopAppServerController | undefined;
let connectionsToClose: ReturnType<typeof spawn> | undefined;
let serverToClose: ReturnType<typeof spawn> | undefined;
let tlsProxy: TlsServer | undefined;
const tlsSockets = new Set<Socket>();
let primaryFailed = false;
try {
  mockLlm = await startMockLlm((req) => {
    assert.equal(req.path, "/chat/completions");
    const completion = req.body as { stream?: boolean; tools?: unknown[] };
    if (completion.tools?.length) completions += 1;
    return { text: completion.stream && completion.tools?.length ? "recovery response" : '{"operation":"noop"}' };
  });
  const address = auth.address();
  assert(address && typeof address !== "string");
  const api = `http://127.0.0.1:${address.port}`;
  const configPath = process.env.TALOS_CONFIG!;
  const config = JSON.parse(await readFile(configPath, "utf8"));
  config.timezone = "${TALOS_DESKTOP_RECOVERY_TIMEZONE}";
  process.env.TALOS_DESKTOP_RECOVERY_TIMEZONE = "America/New_York";
  config.gateway.auth = true;
  config.cloud.api_base_url = api;
  config.llm.provider = "deepseek";
  config.llm.model = "deepseek-chat";
  config.agent.inner_model = { provider: "deepseek", id: "deepseek-chat" };
  config.llm.deepseek.base_url = mockLlm.url;
  config.llm.deepseek.api_key = "controlled-fixture";
  config.llm.deepseek.models = [{ id: "deepseek-chat", name: "Controlled recovery", context_window: 65536, reasoning: false, input: ["text"], cost: {} }];
  const connectionsPort = await freePort();
  const tlsPort = await freePort();
  const httpPort = await freePort();
  const cert = path.join(home, "tls.crt");
  const key = path.join(home, "tls.key");
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1", "-addext", "basicConstraints=critical,CA:FALSE", "-addext", "keyUsage=critical,digitalSignature,keyEncipherment", "-addext", "extendedKeyUsage=serverAuth"], { stdio: "ignore" });
  tlsProxy = createTlsServer({ key: await readFile(key), cert: await readFile(cert) }, (client) => {
    const upstream = connectSocket(connectionsPort, "127.0.0.1");
    tlsSockets.add(client);
    tlsSockets.add(upstream);
    const cleanup = () => {
      tlsSockets.delete(client);
      tlsSockets.delete(upstream);
      client.destroy();
      upstream.destroy();
    };
    client.on("error", cleanup);
    upstream.on("error", cleanup);
    client.pipe(upstream);
    upstream.pipe(client);
  });
  await new Promise<void>((resolve) => tlsProxy!.listen(tlsPort, "127.0.0.1", resolve));
  const origin = `https://127.0.0.1:${tlsPort}`;
  config.connections = { base_url: origin, trusted_ca_file: cert, registration: null };
  config.sync = { enabled: true };
  await writeFile(configPath, JSON.stringify(config));
  const connectionsHome = path.join(home, "connections");
  await mkdir(path.join(connectionsHome, "conf"), { recursive: true });
  const connectionsConfig = {
    gateway: { host: "127.0.0.1", port: connectionsPort, auth: true },
    // Only the product configs resolve the recovery timezone placeholder.
    timezone: process.env.TALOS_DESKTOP_RECOVERY_TIMEZONE, logging: config.logging,
    cloud: { api_base_url: config.cloud.api_base_url, web_base_url: config.cloud.web_base_url },
    connections: { base_url: origin, preview_base_url: null, allowed_origins: [], trust_forwarded_proto: false },
  };
  const connectionsPath = path.join(connectionsHome, "conf/talos-connections.yaml");
  await writeFile(connectionsPath, JSON.stringify(connectionsConfig));
  const connections = spawn(process.env.TALOS_CONNECTIONS_BIN!, [], { env: { ...process.env, TALOS_HOME: connectionsHome, TALOS_CONNECTIONS_CONFIG: connectionsPath, TALOS_CONFIG: undefined, TALOS_DESKTOP_HOSTNAME: undefined }, stdio: ["ignore", "ignore", "inherit"] });
  connectionsToClose = connections;
  await waitFor(async () => { try { return (await fetch(`http://127.0.0.1:${connectionsPort}/health`)).ok; } catch { return false; } });
  const serverHome = path.join(home, "server");
  await mkdir(path.join(serverHome, "conf"), { recursive: true });
  const serverConfig = structuredClone(config);
  serverConfig.gateway.port = httpPort;
  serverConfig.connections.registration = null;
  const serverPath = path.join(serverHome, "selected-config.yaml");
  await writeFile(serverPath, JSON.stringify(serverConfig));
  const server = spawn(process.env.TALOS_SERVER_BIN!, [], { env: { ...process.env, TALOS_HOME: serverHome, TALOS_CONFIG: serverPath, TALOS_DESKTOP_HOSTNAME: undefined }, stdio: ["ignore", "ignore", "inherit"] });
  serverToClose = server;
  await waitFor(async () => { try { return (await fetch(`http://127.0.0.1:${httpPort}/health`)).ok; } catch { return false; } });
  await mkdir(path.join(home, "auth"), { recursive: true });
  await writeFile(path.join(home, "auth/cloud-session.json"), JSON.stringify({ schema_version: 2, cloud_api_base_url: api,
    access_token: token, token_type: "Bearer", expires_at_ms: Date.now() + 3600000, last_used_at_ms: Date.now(), user }), { mode: 0o600 });
  const bridges: DesktopMainAppServerBridge[] = [];
  const requests: Array<{ method: string; params: unknown; authorized: boolean }> = [];
  const errors: Array<AppProtocol.ErrorCode | null> = [];
  const terminations: AppProtocol.SubscriptionTerminatedNotification[] = [];
  const controller = new DesktopAppServerController({
    command: process.env.TALOS_APP_SERVER_BIN, env: { ...process.env, TALOS_DESKTOP_HOSTNAME: "recovery-desktop" }, desktopHost: true, clientKind: "desktop",
    restartDelayMs: 10,
    bridgeFactory: (options) => {
      const bridge = createDesktopMainAppServerBridge(options);
      const invoke: typeof bridge.invoke = bridge.invoke.bind(bridge);
      bridge.invoke = <T>(method: AppProtocol.ClientMethod, params: unknown, options?: { actorCredentials?: AppProtocol.ActorCredentials | null }) => {
        requests.push({ method, params, authorized: options?.actorCredentials?.credential.token === token });
        return invoke<T>(method, params, options);
      };
      bridges.push(bridge);
      return bridge;
    },
    onEvent: (event) => events.push(event),
    onSubscriptionTerminated: (notification) => terminations.push(notification),
    onRuntimeState: (state) => { if (state.kind === "error") errors.push(state.error?.code ?? null); },
  });
  controllerToClose = controller;
  await controller.connect();
  // Desktop enrollment intentionally owns its managed config path. The Server
  // also verifies startup settings selected through a different TALOS_CONFIG.
  for (const [logHome, logName] of [[home, "talos.log"], [serverHome, "talos.log"], [connectionsHome, "talos-connections.log"]] as const) {
    let startupTimestamp = "";
    await waitFor(async () => {
      startupTimestamp = (await readFile(path.join(logHome, "logs", logName), "utf8")).split(/\s+/)[0] ?? "";
      return startupTimestamp.length > 0;
    });
    const expectedOffset = new Intl.DateTimeFormat("en-US", { timeZone: "America/New_York", timeZoneName: "longOffset" })
      .formatToParts(new Date(startupTimestamp)).find((part) => part.type === "timeZoneName")!.value.replace("GMT", "");
    assert(startupTimestamp.endsWith(expectedOffset), `Startup log did not use the configured root timezone: ${startupTimestamp}`);
  }
  console.log("CASE desktop_and_selected_server_config_timezone PASS");
  const options = { actorCredentials: { credential: { type: "existing_session_token" as const, token } } };
  await controller.invoke("user/current", {}, options);
  const params = { sessionId: randomUUID(), turnId: null, sinceEventId: null, replayLimit: 50, closeWhenIdle: false, closeOnTerminal: false };
  // Status is a local snapshot. Execution starts after background enrollment
  // establishes this account's Computer ownership, independently of polling.
  const computerId = await waitForOwnedComputer(controller, options);
  const local = await controller.invoke<AppProtocol.LocalComputerResponse>("computer/local", null, options);
  assert.equal(local.nodeId, computerId);
  const httpOrigin = `http://127.0.0.1:${httpPort}`;
  const connectionsOrigin = `http://127.0.0.1:${connectionsPort}`;
  const headers = { Authorization: `Bearer ${token}` };
  assert((await fetch(`${httpOrigin}/v1/user`, { headers })).ok);
  const retiredApi = await fetch(`${httpOrigin}/v1/sync/status`, { headers });
  assert.equal(retiredApi.status, 404);
  console.log("CASE desktop_enrollment_from_legacy_config PASS");
  const turn = { providerKind: "kernel" as const, sessionId: params.sessionId, input: { content: [{ type: "text", text: "before restart" }] }, modelSelection: null, userPermissionMode: "fullAccess", projectId: null, currentDirectory: null, clientRequestId: randomUUID() };
  await controller.invoke("turn/start", turn, options);
  await waitFor(async () => (await controller.invoke<AppProtocol.SessionHistoryResponse>("session/history", { sessionId: params.sessionId, limit: 50, cursor: null }, options)).data.length === 1);
  await assert.rejects(bridges[0]!.invoke("event/subscribe", params), (error) => error instanceof TalosApiError && error.code === "unauthenticated");
  const subscribed = await controller.invoke<AppProtocol.SubscribeTimelineResponse>("event/subscribe", params, options);
  await waitFor(async () => events.some((event) => event.event.type === "agent" && event.event.data.payload.type === "turnCompleted"));
  const cursor = events.at(-1)!.eventId;
  const identity = await controller.invoke<AppProtocol.DesktopComputerIdentityResponse>("desktop/computerIdentity", null);
  assert.equal(identity.nodeId, computerId);
  assert(identity.systemInfo?.architecture);
  assert(identity.systemInfo.logicalCpuCount > 0);
  assert(identity.systemInfo.runtimeVersion);
  const beforeIds = events.map((event) => event.eventId);
  assert(bridges[0]!.client.transport.terminate("SIGTERM"));
  const deadline = Date.now() + 30000;
  while (bridges.length < 2 && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  await controller.invoke("user/current", {}, options);
  assert.deepEqual(await controller.invoke("desktop/computerIdentity", null), identity);
  assert.equal(await waitForOwnedComputer(controller, options), computerId);
  await waitFor(async () => {
    const response = await fetch(`${connectionsOrigin}/v1/computers/${computerId}`, { headers });
    return (await response.json()).data?.available === true;
  });
  const registered = await fetch(`${connectionsOrigin}/v1/computers/${computerId}`, { headers });
  const registeredComputer = (await registered.json()).data as AppProtocol.NodeInfo;
  assert.equal(registeredComputer.systemInfo?.architecture, identity.systemInfo.architecture);
  assert.equal(registeredComputer.systemInfo?.runtimeVersion, identity.systemInfo.runtimeVersion);
  assert.equal(typeof registeredComputer.lastHeartbeatAt, "number");
  await controller.invoke("turn/start", { ...turn, input: { content: [{ type: "text", text: "after restart" }] }, clientRequestId: randomUUID() }, options);
  await waitFor(async () => events.filter((event) => event.event.type === "agent" && event.event.data.payload.type === "turnCompleted").length === 2);
  assert.equal(completions, 2);
  assert.equal(new Set(events.map((event) => event.eventId)).size, events.length);
  assert.deepEqual(events.slice(0, beforeIds.length).map((event) => event.eventId), beforeIds);
  assert.equal((requests.filter((request) => request.method === "event/subscribe")[2]!.params as AppProtocol.SubscribeTimelineRequest).sinceEventId, cursor);
  const recovered = await controller.invoke<AppProtocol.RecoverTimelineResponse>("timeline/recover", { sessionId: params.sessionId, afterEventId: null, replayLimit: 100 }, options);
  assert.deepEqual(events.map((event) => event.eventId), recovered.replay.events.map((event) => event.eventId));
  const removed = await controller.invoke<AppProtocol.EventUnsubscribeResponse>("event/unsubscribe", { subscriptionId: subscribed.subscriptionId }, options);
  // Registration may briefly report an unavailable outbound Computer while its new stream publishes.
  assert(errors.every((code) => code === AppProtocol.ErrorCode.ServiceUnavailable), `Recovery failed: ${errors.join(",")}`);
  assert.deepEqual(terminations, []);
  assert.equal(bridges.length, 2);
  assert.equal(removed.unsubscribed, true);
  assert.notEqual(removed.subscriptionId, subscribed.subscriptionId);
  assert.deepEqual(requests.filter((request) => request.method === "event/subscribe").map((request) => request.authorized), [false, true, true]);
  // Both gateways retain authorization locally. Cloud failure must not add
  // introspection, delay metadata/History/status, or prevent local idle deletion.
  assert((await fetch(`${httpOrigin}/v1/user`, { headers })).ok);
  const beforeOffline = { introspections, accountReads };
  cloudAvailable = false;
  const writer = new DatabaseSync(path.join(home, "data", "talos.db"));
  assert.equal(writer.prepare("SELECT COUNT(*) AS count FROM sqlite_master WHERE type='table' AND name='resource_revisions'").get()?.count, 0);
  console.log("CASE desktop_execution_avoids_retired_capture_writes PASS");
  // Post-Turn effects may still own a short write transaction. Acquire the
  // fixture lock before timing reads, yielding so the HTTP fixture can settle.
  await waitFor(async () => {
    try { writer.exec("BEGIN IMMEDIATE"); return true; }
    catch (error) {
      if (error instanceof Error && "errcode" in error && error.errcode === 5) return false;
      throw error;
    }
  }, 2000).catch((error: unknown) => { writer.close(); throw error; });
  const started = performance.now();
  let readDeadline: ReturnType<typeof setTimeout> | undefined;
  try {
    const reads = Promise.all([
      controller.invoke<AppProtocol.SessionHistoryResponse>("session/history", { sessionId: params.sessionId, limit: null, cursor: null }, options),
      controller.invoke("session/get", { sessionId: params.sessionId }, options),
      controller.invoke("session/list", { nodeId: null, limit: null, offset: null, projectId: null }, options),
      controller.invoke("computer/local", null, options),
      fetch(`${httpOrigin}/v1/computers/local`, { headers }),
      controller.invoke("session/active_turn", { sessionId: params.sessionId }, options),
    ]);
    const localReads = await Promise.race([reads, new Promise<never>((_resolve, reject) => {
      readDeadline = setTimeout(() => reject(new Error("Local Desktop reads waited for the SQLite writer.")), 2000);
    })]);
    assert.equal(localReads[0].data.length, 2);
    assert(localReads[4].ok);
    assert(performance.now() - started < 2000, "offline local Desktop/Web reads stalled");
    const offlineLive = await controller.invoke<AppProtocol.SubscribeTimelineResponse>("event/subscribe", { ...params, sinceEventId: events.at(-1)!.eventId }, options);
    await controller.invoke("event/unsubscribe", { subscriptionId: offlineLive.subscriptionId }, options);
    console.log(`CASE desktop_sqlite_writer_local_reads PASS ${(performance.now() - started).toFixed(1)}ms`);
  } finally {
    clearTimeout(readDeadline);
    writer.exec("ROLLBACK");
    writer.close();
  }
  await controller.invoke("session/delete", { sessionId: params.sessionId }, options);
  assert.deepEqual(await controller.invoke("desktop/computerIdentity", null), identity);
  console.log("CASE desktop_computer_hardware_survives_restart_and_cloud_outage PASS");
  assert.deepEqual({ introspections, accountReads }, beforeOffline, "local reads/Live/deletion must not call Cloud");
  cloudAvailable = true;
  console.log(`CASE desktop_cloud_offline_local_reads_and_idle_delete PASS ${(performance.now() - started).toFixed(1)}ms`);
  assert(introspections > 0);
  console.log("CASE desktop_authenticated_backend_restart PASS");
} catch (error) {
  primaryFailed = true;
  throw error;
} finally {
  try { await controllerToClose?.close(); }
  finally {
    await stopChild(serverToClose);
    await stopChild(connectionsToClose);
    for (const socket of tlsSockets) socket.destroy();
    tlsSockets.clear();
    if (tlsProxy) await new Promise<void>((resolve) => tlsProxy!.close(() => resolve()));
    let mockError: unknown;
    try { await mockLlm?.close(); }
    catch (error) { mockError = error; }
    let authError: unknown;
    try { await new Promise<void>((resolve, reject) => auth.close((error) => error ? reject(error) : resolve())); }
    catch (error) { authError = error; }
    if (!primaryFailed) {
      if (mockError) throw mockError;
      if (authError) throw authError;
    }
  }
}

async function startMockLlm(
  handler: (req: { path: string; headers: Record<string, string>; body: unknown }) => Record<string, unknown>,
): Promise<{ url: string; close: () => Promise<void> }> {
  const binary = process.env.TALOS_E2E_MOCKLLM_BIN;
  assert(binary, "TALOS_E2E_MOCKLLM_BIN must be set by the runner");
  const child = spawn(binary, ["--stdio"], { stdio: ["pipe", "pipe", "inherit"] });
  let firstError: unknown;
  const recordError = (error: unknown) => { if (firstError === undefined) firstError = error; };
  child.stdin.on("error", recordError);
  let exitCode: number | null = null;
  let exitSignal: NodeJS.Signals | null = null;
  const exitDone = new Promise<void>((resolve) => {
    child.once("error", (error) => { recordError(error); resolve(); });
    child.once("exit", (code, signal) => { exitCode = code; exitSignal = signal; resolve(); });
  });
  const lines = createInterface({ input: child.stdout });
  lines.on("error", recordError);
  const writeReply = (payload: string) => {
    if (!child.stdin.writableEnded && !child.stdin.destroyed) {
      child.stdin.write(payload + "\n");
    }
  };
  let ready = false;
  let url = "";
  const urlReady = new Promise<void>((resolve) => {
    lines.on("line", (line) => {
      if (!ready) {
        ready = true;
        url = line.trim();
        resolve();
        return;
      }
      if (!line.trim()) return;
      try {
        const reply = handler(JSON.parse(line));
        writeReply(JSON.stringify(reply));
      } catch (error) {
        recordError(error);
        writeReply('{"status":500,"json":{"error":{"type":"mock_handler_error","message":"mock handler failed"}}}');
        if (!child.stdin.writableEnded && !child.stdin.destroyed) child.stdin.end();
      }
    });
    lines.once("close", () => { if (!ready) { ready = true; resolve(); } });
  });
  await urlReady;
  let validLoopback = false;
  try {
    const parsed = new URL(url);
    const port = Number(parsed.port);
    validLoopback = parsed.protocol === "http:" && parsed.hostname === "127.0.0.1"
      && !parsed.username && !parsed.password && parsed.pathname === "/"
      && Number.isInteger(port) && port >= 1 && port <= 65535;
  } catch {
    validLoopback = false;
  }
  if (firstError !== undefined || !validLoopback) {
    lines.close();
    if (!child.stdin.writableEnded && !child.stdin.destroyed) child.stdin.end();
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGTERM");
    await exitDone;
    throw firstError ?? new Error(`mockllm failed to start: ${url}`);
  }
  return {
    url,
    close: async () => {
      if (!child.stdin.writableEnded && !child.stdin.destroyed) child.stdin.end();
      await exitDone;
      lines.close();
      if (firstError !== undefined) throw firstError;
      if (exitSignal) throw new Error(`mockllm exited on signal ${exitSignal}`);
      assert.equal(exitCode, 0, `mockllm exited with status ${exitCode}`);
    },
  };
}

async function stopChild(child: ReturnType<typeof spawn> | undefined): Promise<void> {
  if (child && child.exitCode === null && child.signalCode === null) {
    const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
    child.kill("SIGINT");
    await exited;
  }
}

async function freePort(): Promise<number> {
  const socket = createSocket();
  await new Promise<void>((resolve) => socket.listen(0, "127.0.0.1", resolve));
  const address = socket.address();
  assert(address && typeof address !== "string");
  await new Promise<void>((resolve) => socket.close(() => resolve()));
  return address.port;
}
async function waitForOwnedComputer(
  controller: DesktopAppServerController,
  options: { actorCredentials: AppProtocol.ActorCredentials },
): Promise<string> {
  let computerId: string | null = null;
  await waitFor(async () => {
    const status = await controller.invoke<AppProtocol.LocalComputerResponse>("computer/local", null, options);
    computerId = status.nodeId;
    return computerId !== null && computerId !== "local";
  });
  assert(computerId);
  return computerId;
}
async function waitFor(probe: () => Promise<boolean>, timeoutMs = 30000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) { if (await probe()) return; await new Promise((resolve) => setTimeout(resolve, 20)); }
  throw new Error("Desktop recovery scenario timed out.");
}
