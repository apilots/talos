import { describe, expect, it, vi } from "vitest";
import { TalosClient } from "../client";
import type { HttpAdapter, StreamAdapter } from "../adapters";
import type * as AppProtocol from "../generated/app-protocol";

function createClient(
  request: HttpAdapter["request"],
  capabilities?: AppProtocol.ServerCapabilities,
) {
  const stream: StreamAdapter = { stream: vi.fn().mockResolvedValue(undefined) };
  return new TalosClient(
    { request },
    stream,
    "https://talos.test",
    undefined,
    undefined,
    undefined,
    capabilities ? { capabilities } : undefined,
  );
}

const mkAgent = (nodeId: string, agentId: string, lastActivityAt: number) => ({
  agentRef: { nodeId, agentId },
  name: `${nodeId}-${agentId}`,
  enabled: true,
  providerKind: "kernel" as const,
  definitionRevision: 1,
  system: false,
  conversationSessionId: `s-${agentId}`,
  metadata: null,
  available: true,
  activity: { lastActivityAt },
});

const mkProject = (nodeId: string, projectId: string, updatedAt: number) => ({
  nodeId,
  project_id: projectId,
  name: `Project ${projectId}`,
  directory: `/workspace/${projectId}`,
  status: { state: "available" as const, reason: null },
  created_at: updatedAt,
  updated_at: updatedAt,
  session_count: 1,
});

const mkSession = (nodeId: string, id: string, lastActivity: number) => ({
  hasActiveTurn: false,
  providerKind: "kernel" as const,
  nodeId,
  id,
  sessionKind: "standard" as const,
  title: `Session ${id}`,
  userId: "user-1",
  sourceType: "web" as const,
  sourceProvider: "kernel" as const,
  modelSelection: { modelRef: { provider: "openai", id: "gpt-4o" }, reasoningEffort: null },
  effectiveMode: null,
  createdAt: lastActivity,
  lastActivity,
  messageCount: 1,
  usage: { tokens: { input: 1, output: 1, total: 2 }, context: null },
  projectId: null,
  currentDirectory: null,
  pinned: false,
});

describe("TalosClient omitted-nodeId aggregation on relay connection planes", () => {
  it.each([true, false])("aggregates online Computers with a route-aware directory (relay=%s)", async relay => {
    const request = vi.fn<HttpAdapter["request"]>().mockImplementation((url, options) => {
      if (url === "https://talos.test/v1/capabilities") {
        return Promise.resolve({ relay, computerRoutes: { versions: [1] } });
      }
      if (url.startsWith("https://talos.test/v1/computers")) {
        return Promise.resolve({
          data: [
            { nodeId: "comp-a", displayName: "Studio Mac", available: true },
            { nodeId: "comp-b", displayName: "Cloud Box", available: true },
            { nodeId: "comp-off", displayName: "Offline Box", available: false },
          ],
          nextCursor: null,
          total: 3,
        });
      }
      const target = options?.headers?.["x-talos-computer"];
      if (!target) {
        return Promise.reject(new Error(`Unexpected unscoped call to ${url}`));
      }
      if (url.startsWith("https://talos.test/v1/agents")) {
        if (target === "comp-a") {
          return Promise.resolve({ data: [mkAgent("comp-a", "a1", 200)], nextCursor: null });
        }
        return Promise.resolve({ data: [mkAgent("comp-b", "b1", 500)], nextCursor: null });
      }
      if (url.startsWith("https://talos.test/v1/projects")) {
        if (target === "comp-a") {
          return Promise.resolve({ projects: [mkProject("comp-a", "p1", 300), mkProject("comp-a", "p2", 100)] });
        }
        return Promise.resolve({ projects: [mkProject("comp-b", "p3", 450)] });
      }
      if (url.startsWith("https://talos.test/v1/sessions")) {
        if (target === "comp-a") {
          return Promise.resolve({ sessions: [mkSession("comp-a", "s1", 300), mkSession("comp-a", "s2", 100)] });
        }
        return Promise.resolve({ sessions: [mkSession("comp-b", "s3", 500), mkSession("comp-b", "s4", 200)] });
      }
      return Promise.reject(new Error(`Unhandled url ${url}`));
    });

    const client = createClient(request as HttpAdapter["request"]);

    const agents = await client.agents.list({ limit: 10 });
    expect(agents.data.map((item) => `${item.agentRef.nodeId}:${item.agentRef.agentId}`)).toEqual([
      "comp-b:b1",
      "comp-a:a1",
    ]);
    expect(agents.nextCursor).toBeNull();

    const projects = await client.projects.list({});
    expect(projects.projects.map((item) => `${item.nodeId}:${item.project_id}`)).toEqual([
      "comp-b:p3",
      "comp-a:p1",
      "comp-a:p2",
    ]);

    const sessions = await client.sessions.list({ projectId: null, limit: 2, offset: 1, providerKind: "kernel" });
    expect(sessions.sessions.map((item) => `${item.nodeId}:${item.id}`)).toEqual([
      "comp-a:s1",
      "comp-b:s4",
    ]);

    const filters = { pinned: false, withoutProject: true, projectId: null, limit: 2, offset: null };
    const first = await client.sessions.list(filters);
    const second = await client.sessions.list({ ...filters, after: first.nextCursor });
    expect([...first.sessions, ...second.sessions].map(session => session.id)).toEqual(["s3", "s1", "s4", "s2"]);
    expect(request.mock.calls.some(([url]) => url.includes("withoutProject=true") && url.includes("pinned=false"))).toBe(true);

    // A missing Computer must not turn one Agent lookup into a cross-Computer search.
    await expect(client.sessions.list({
      kind: "work", boundAgentId: "reviewer", projectId: null, limit: 20, offset: null,
    })).rejects.toThrow();

    const allSessions = await client.sessions.list();
    expect(allSessions.sessions.map((item) => `${item.nodeId}:${item.id}`)).toEqual([
      "comp-b:s3",
      "comp-a:s1",
      "comp-b:s4",
      "comp-a:s2",
    ]);

    const capabilitiesCalls = request.mock.calls.filter(([url]) => url.endsWith("/v1/capabilities"));
    expect(capabilitiesCalls).toHaveLength(1);
  });

  it("reports unavailable computers via listAllComputers helpers for projects and sessions", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockImplementation((url, options) => {
      if (url.startsWith("https://talos.test/v1/computers")) {
        return Promise.resolve({
          data: [
            { nodeId: "comp-a", displayName: "Studio Mac", available: true },
            { nodeId: "comp-b", displayName: "Flaky Box", available: true },
            { nodeId: "comp-off", displayName: "Offline Box", available: false },
          ],
          nextCursor: null,
          total: 3,
        });
      }
      const target = options?.headers?.["x-talos-computer"];
      if (target === "comp-b") {
        return Promise.reject(new Error("503 Service Unavailable"));
      }
      if (url.startsWith("https://talos.test/v1/projects")) {
        return Promise.resolve({ projects: [mkProject("comp-a", "p1", 300)] });
      }
      if (url.startsWith("https://talos.test/v1/sessions")) {
        return Promise.resolve({ sessions: [mkSession("comp-a", "s1", 300)] });
      }
      return Promise.reject(new Error(`Unexpected ${url}`));
    });

    const client = createClient(request as HttpAdapter["request"], { relay: true, sessionArtifacts: false, swarm: false });
    const projects = await client.projects.listAllComputers();
    expect(projects.items.map((entry) => entry.item.project_id)).toEqual(["p1"]);
    expect(projects.unavailableComputers).toEqual([
      { computerId: "comp-off", computerName: "Offline Box", reason: "offline" },
      { computerId: "comp-b", computerName: "Flaky Box", reason: "unreachable", error: "503 Service Unavailable" },
    ]);

    const sessions = await client.sessions.listAllComputers({ limit: 10 });
    expect(sessions.items.map((entry) => entry.item.id)).toEqual(["s1"]);
    expect(sessions.unavailableComputers).toEqual([
      { computerId: "comp-off", computerName: "Offline Box", reason: "offline" },
      { computerId: "comp-b", computerName: "Flaky Box", reason: "unreachable", error: "503 Service Unavailable" },
    ]);
  });

  it.each([
    [undefined, "upgradeRequired"],
    [{ versions: [1], extra: true }, "malformedDiscovery"],
    [{ versions: Array.from({ length: 17 }, (_, i) => i + 1) }, "malformedDiscovery"],
    [{ versions: [1, 0x1_0000_0000] }, "malformedDiscovery"],
    [{ versions: [1], lanDirectVersions: null }, "malformedDiscovery"],
  ] as const)("rejects invalid relay capabilities %j before product requests", async (computerRoutes, kind) => {
    const request = vi.fn<HttpAdapter["request"]>();
    const capabilities = { relay: true, sessionArtifacts: false, swarm: false, computerRoutes };
    const client = createClient(request as HttpAdapter["request"], capabilities as unknown as AppProtocol.ServerCapabilities);
    await expect(client.projects.list({})).rejects.toMatchObject({ kind });
    expect(request).not.toHaveBeenCalled();
  });

  it("preserves direct single-node calls when relay === false or when nodeId is explicit", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockImplementation((url) => {
      if (url === "https://talos.test/v1/capabilities") {
        return Promise.resolve({ relay: false });
      }
      if (url.startsWith("https://talos.test/v1/agents")) {
        return Promise.resolve({ data: [mkAgent("local", "a1", 100)], nextCursor: null });
      }
      if (url.startsWith("https://talos.test/v1/projects")) {
        return Promise.resolve({ projects: [mkProject("local", "p1", 100)] });
      }
      if (url.startsWith("https://talos.test/v1/sessions")) {
        return Promise.resolve({ sessions: [mkSession("local", "s1", 100)] });
      }
      return Promise.reject(new Error(`Unexpected ${url}`));
    });

    const localClient = createClient(request as HttpAdapter["request"]);
    await expect(localClient.agents.list({})).resolves.toMatchObject({ data: [{ agentRef: { agentId: "a1" } }] });
    await expect(localClient.projects.list({})).resolves.toMatchObject({ projects: [{ project_id: "p1" }] });
    await expect(localClient.sessions.list()).resolves.toMatchObject({ sessions: [{ id: "s1" }] });

    const relayClient = createClient(request as HttpAdapter["request"], { relay: true, sessionArtifacts: false, swarm: false });
    await relayClient.agents.list({ nodeId: "comp-a" });
    await relayClient.projects.list({ nodeId: "comp-a" });
    await relayClient.forComputer("comp-a").sessions.list();

    expect(request.mock.calls.some(([url]) => url.startsWith("https://talos.test/v1/computers"))).toBe(false);
  });
});
