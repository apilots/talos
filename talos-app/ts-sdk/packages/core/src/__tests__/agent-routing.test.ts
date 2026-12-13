import { expect, it, vi } from "vitest";
import { TalosClient } from "../client";
import { AppServerClient } from "../app-server";
import type { HttpAdapter, StreamAdapter } from "../adapters";
import type { AgentCreateRequest, AgentUpdateRequest } from "../generated/app-protocol";
import { RecordingTransport } from "./app-server.fixture";

it("keeps Agent management on Server and preserves the public Computer identity in both transports", async () => {
  const agentRef = { nodeId: "personal/computer", agentId: "reviewer/one" };
  const create: AgentCreateRequest = {
    agentRef, name: "Reviewer", enabled: true, description: "Review",
    providerKind: "kernel", avatar: { type: "preset", shape: "orbit", color: "blue" }, modelSelection: null,
  };
  const update: AgentUpdateRequest = { ...create, expectedDefinitionRevision: 2, expectedMetadataRevision: 3 };
  const read = { agentRef };
  const removal = { agentRef, expectedDefinitionRevision: 4 };
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
  const stream: StreamAdapter = { stream: vi.fn().mockResolvedValue(undefined) };
  const root = new TalosClient({ request: request as HttpAdapter["request"] }, stream, "https://talos.test");
  const transport = new RecordingTransport();
  const rpcRequest = vi.spyOn(transport, "request");
  const rpc = new AppServerClient(transport);
  for (const client of [root, root.forComputer("another-computer"), rpc]) {
    await client.agentProviders.list({ nodeId: agentRef.nodeId });
    await client.agents.list({ nodeId: agentRef.nodeId });
    await client.agents.read(read);
    await client.agents.create(create);
    await client.agents.update(update);
    await client.agents.delete(removal);
  }
  const base = "https://talos.test/v1/agents";
  const route = `${base}/reviewer%2Fone`;
  const calls = [
    ["https://talos.test/v1/computers/personal%2Fcomputer/agent-providers"],
    [`${base}?nodeId=personal%2Fcomputer`, undefined],
    [`${route}?nodeId=personal%2Fcomputer`],
    [base, { method: "POST", body: JSON.stringify(create) }],
    [route, { method: "PUT", body: JSON.stringify(update) }],
    [route, { method: "DELETE", body: JSON.stringify(removal) }],
  ];
  expect(request.mock.calls).toEqual([...calls, ...calls]);
  expect(rpcRequest.mock.calls).toEqual([
    ["agentProvider/list", { nodeId: agentRef.nodeId }],
    ["agent/list", { nodeId: agentRef.nodeId }], ["agent/read", read], ["agent/create", create],
    ["agent/update", update], ["agent/delete", removal],
  ]);
});

it("requests Session Agent identity only when explicitly enabled", async () => {
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
  const stream: StreamAdapter = { stream: vi.fn().mockResolvedValue(undefined) };
  const client = new TalosClient({ request: request as HttpAdapter["request"] }, stream, "https://talos.test");
  await client.sessions.get({ sessionId: "session" });
  await client.sessions.get({ sessionId: "session", includeAgentIdentity: false });
  await client.sessions.get({ sessionId: "session", includeAgentIdentity: true });
  await client.sessions.list();
  await client.sessions.list({ projectId: null, limit: null, offset: null, includeAgentIdentity: false });
  await client.sessions.list({ projectId: null, limit: null, offset: null, includeAgentIdentity: true, nodeId: "worker" });
  expect(request.mock.calls.map(([url]) => url)).toEqual([
    "https://talos.test/v1/sessions/session", "https://talos.test/v1/sessions/session",
    "https://talos.test/v1/sessions/session?includeAgentIdentity=true",
    "https://talos.test/v1/sessions", "https://talos.test/v1/sessions",
    "https://talos.test/v1/sessions?includeAgentIdentity=true&nodeId=worker",
  ]);
});
