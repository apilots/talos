import { expect, it, vi } from "vitest";
import { TalosClient } from "../client";
import { AppServerClient } from "../app-server";
import type { HttpAdapter, StreamAdapter } from "../adapters";
import type { AgentCreateRequest, AgentUpdateRequest } from "../generated/app-protocol";
import { RecordingTransport } from "./app-server.fixture";

it("attaches x-talos-computer when scoped via forComputer and preserves public identity across transports", async () => {
  const agentRef = { nodeId: "personal/computer", agentId: "reviewer/one" };
  const create: AgentCreateRequest = {
    agentRef, name: "Reviewer", enabled: true, description: "Review",
    providerKind: "kernel", avatar: { type: "preset", shape: "orbit", color: "blue" }, modelSelection: null,
  };
  const update: AgentUpdateRequest = { ...create, expectedDefinitionRevision: 2, expectedMetadataRevision: 3 };
  const status = { nodeId: agentRef.nodeId, providerKind: "codex" as const, refresh: true };
  const read = { agentRef };
  const removal = { agentRef, expectedDefinitionRevision: 4 };
  const send = { agentRef, clientRequestId: "req-1", text: "hello primary" };
  const merge = { agentRef, expectedMetadataRevision: 2, successorAgentId: "two", expectedSuccessorRevision: 1, confirm: false };
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
  const stream: StreamAdapter = { stream: vi.fn().mockResolvedValue(undefined) };
  const root = new TalosClient({ request: request as HttpAdapter["request"] }, stream, "https://talos.test");
  const scoped = root.forComputer(agentRef.nodeId);
  const transport = new RecordingTransport();
  const rpcRequest = vi.spyOn(transport, "request");
  const rpc = new AppServerClient(transport);
  for (const client of [root, scoped, rpc]) {
    await client.agentProviders.list({ nodeId: agentRef.nodeId });
    await client.agentProviders.accountStatus(status);
    await client.agents.list({ nodeId: agentRef.nodeId });
    await client.agents.read(read);
    await client.agents.create(create);
    await client.agents.update(update);
    await client.agents.delete(removal);
    await client.agents.send(send);
    await client.agents.merge(merge);
  }
  const base = "https://talos.test/v1/agents";
  const route = `${base}/reviewer%2Fone`;
  const headers = { "x-talos-computer": agentRef.nodeId };
  expect(request.mock.calls).toEqual([
    ["https://talos.test/v1/computers/personal%2Fcomputer/agent-providers"],
    ["https://talos.test/v1/agent-providers/account-status?nodeId=personal%2Fcomputer&providerKind=codex&refresh=true"],
    [`${base}?nodeId=personal%2Fcomputer`],
    [`${route}?nodeId=personal%2Fcomputer`],
    [base, { method: "POST", body: JSON.stringify(create) }],
    [route, { method: "PUT", body: JSON.stringify(update) }],
    [route, { method: "DELETE", body: JSON.stringify(removal) }],
    [`${route}/send`, { method: "POST", body: JSON.stringify(send) }],
    [`${route}/merge`, { method: "POST", body: JSON.stringify(merge) }],
    ["https://talos.test/v1/computers/personal%2Fcomputer/agent-providers", { headers }],
    ["https://talos.test/v1/agent-providers/account-status?nodeId=personal%2Fcomputer&providerKind=codex&refresh=true", { headers }],
    [`${base}?nodeId=personal%2Fcomputer`, { headers }],
    [`${route}?nodeId=personal%2Fcomputer`, { headers }],
    [base, { method: "POST", body: JSON.stringify(create), headers }],
    [route, { method: "PUT", body: JSON.stringify(update), headers }],
    [route, { method: "DELETE", body: JSON.stringify(removal), headers }],
    [`${route}/send`, { method: "POST", body: JSON.stringify(send), headers }],
    [`${route}/merge`, { method: "POST", body: JSON.stringify(merge), headers }],
  ]);
  expect(rpcRequest.mock.calls).toEqual([
    ["agentProvider/list", { nodeId: agentRef.nodeId }],
    ["agentProvider/accountStatus", status],
    ["agent/list", { nodeId: agentRef.nodeId }], ["agent/read", read], ["agent/create", create],
    ["agent/update", update], ["agent/delete", removal], ["agent/send", send], ["agent/merge", merge],
  ]);
});

it("aggregates All Computers Agents concurrently with global cursor and unavailableComputers", async () => {
  const agent = (nodeId: string, agentId: string, name: string, lastActivityAt: number) => ({
    agentRef: { nodeId, agentId },
    name,
    enabled: true,
    providerKind: "kernel" as const,
    definitionRevision: 1,
    system: false,
    conversationSessionId: `s-${agentId}`,
    metadata: null,
    available: true,
    activity: { lastActivityAt },
  });
  const request = vi.fn<HttpAdapter["request"]>().mockImplementation((url, options) => {
    if (url.startsWith("https://talos.test/v1/computers")) {
      return Promise.resolve({
        data: [
          { nodeId: "comp-a", displayName: "Studio Mac", available: true },
          { nodeId: "comp-b", displayName: "Cloud Box", available: true },
          { nodeId: "comp-off", displayName: "Offline Laptop", available: false },
        ],
        nextCursor: null,
        total: 3,
      });
    }
    const target = options?.headers?.["x-talos-computer"];
    if (target === "comp-a") {
      return Promise.resolve({ data: [agent("comp-a", "a1", "Researcher", 200)], nextCursor: null });
    }
    if (target === "comp-b") {
      return Promise.reject(new Error("503 Service Unavailable"));
    }
    return Promise.reject(new Error(`Unexpected target ${String(target)}`));
  });
  const stream: StreamAdapter = { stream: vi.fn().mockResolvedValue(undefined) };
  const client = new TalosClient({ request: request as HttpAdapter["request"] }, stream, "https://talos.test");

  const page = await client.agents.listAllComputers({ limit: 10 });
  expect(page.items).toEqual([
    { computerId: "comp-a", computerName: "Studio Mac", item: agent("comp-a", "a1", "Researcher", 200) },
  ]);
  expect(page.unavailableComputers).toEqual([
    { computerId: "comp-off", computerName: "Offline Laptop", reason: "offline" },
    { computerId: "comp-b", computerName: "Cloud Box", reason: "unreachable", error: "503 Service Unavailable" },
  ]);
});

it("forwards Session filters (providerKind and boundAgentId)", async () => {
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
  const stream: StreamAdapter = { stream: vi.fn().mockResolvedValue(undefined) };
  const client = new TalosClient({ request: request as HttpAdapter["request"] }, stream, "https://talos.test");
  await client.sessions.get({ sessionId: "session" });
  await client.sessions.list();
  await client.sessions.list({ projectId: null, limit: null, offset: null, providerKind: "codex", boundAgentId: "reviewer", nodeId: "computer" });
  expect(request.mock.calls.map(([url]) => url)).toEqual([
    "https://talos.test/v1/sessions/session",
    "https://talos.test/v1/capabilities",
    "https://talos.test/v1/sessions",
    "https://talos.test/v1/sessions?providerKind=codex&boundAgentId=reviewer&nodeId=computer",
  ]);
});
