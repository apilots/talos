import { createHttpClient } from "./http-client.fixture";
import { describe, expect, it, vi } from "vitest";
import { TalosClient } from "../client";
import { AppServerClient } from "../app-server";
import type { HttpAdapter, StreamAdapter } from "../adapters";
import type { ManagedWorkerResponse } from "../generated/app-protocol";
import { RecordingTransport } from "./app-server.fixture";

describe("Computer routing through both client transports", () => {
  it("scopes immutable Session calls and streams without changing the base client", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const stream = vi.fn<StreamAdapter["stream"]>().mockResolvedValue(undefined);
    const client = new TalosClient({ request: request as HttpAdapter["request"] }, { stream }, "https://talos.test");
    const scoped = client.forComputer("computer-b");
    await scoped.sessions.get({ sessionId: "session" });
    await scoped.turns.events("session", undefined, () => undefined);
    await client.sessions.get({ sessionId: "local" });
    await scoped.forComputer("computer-c").sessions.get({ sessionId: "third" });
    expect(request.mock.calls[0][1]?.headers).toEqual({ "x-talos-computer": "computer-b" });
    expect(stream.mock.calls[0][1].headers).toMatchObject({ "x-talos-computer": "computer-b" });
    expect(request.mock.calls[1][1]?.headers).toBeUndefined();
    expect(request.mock.calls[2][1]?.headers).toEqual({ "x-talos-computer": "computer-c" });
  });

  it("keeps File conversion on the selected Worker and Session paths on their saved owner", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const client = createHttpClient(request, "https://talos.test").forComputer("worker-b");
    await client.files.preview.prepare({ source: { kind: "file", fileId: "report" } });
    await client.files.preview.prepare({ source: { kind: "file", fileId: "report", nodeId: "worker-c" } });
    await client.files.preview.prepare({ source: { kind: "sessionPath", sessionId: "saved", path: "report.docx" } });
    expect(request.mock.calls.map(([, options]) => JSON.parse(options!.body as string) as unknown)).toEqual([
      { source: { kind: "file", fileId: "report", nodeId: "worker-b" } },
      { source: { kind: "file", fileId: "report", nodeId: "worker-c" } },
      { source: { kind: "sessionPath", sessionId: "saved", path: "report.docx" } },
    ]);
  });

  it("uses the same saved checkout selector in both transports", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({ checkout: null });
    const httpClient = createHttpClient(request, "https://talos.test");
    const transport = new RecordingTransport();
    const selector = { source: { kind: "session" as const, sessionId: "saved" } };
    await httpClient.fs.gitCheckout(selector);
    await new AppServerClient(transport).readGitCheckout(selector);
    expect(request).toHaveBeenCalledWith("https://talos.test/v1/git/checkout/read", {
      method: "POST", body: JSON.stringify(selector),
    });
    expect(transport.requests).toEqual([{ method: "git/checkout/read", params: selector }]);
  });

  it("targets the same Worker for Agent Provider configuration over HTTP and JSON-RPC", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const http = createHttpClient(request);
    const transport = new RecordingTransport();
    const rpc = new AppServerClient(transport);
    const target = { nodeId: "worker-b" };
    const value = { type: "agentProviders", value: { providerKind: "codex", defaults: null } } as const;
    await http.config.get("agentProviders", target);
    await http.config.update(value, target);
    await rpc.configGet("agentProviders", target);
    await rpc.configUpdate(value, target);
    expect(request.mock.calls).toEqual([
      ["http://localhost:8080/v1/config/agentProviders?nodeId=worker-b"],
      ["http://localhost:8080/v1/config?nodeId=worker-b", { method: "PUT", body: JSON.stringify(value) }],
    ]);
    expect(transport.requests).toEqual([
      { method: "config/get", params: { path: "agentProviders", ...target } },
      { method: "config/update", params: { value, ...target } },
    ]);
  });

  it("uses normalized absolute URLs for workspace info and model requests", async () => {
    const info = { workspaceId: "team", rootPrefix: "/srv/team", userWorkspaceDir: "/srv/team/alice" };
    const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue(info);
    const client = createHttpClient(request, "http://localhost:8080/");
    await expect(client.workspaceDocs.info()).resolves.toEqual(info);
    await client.models.list();
    expect(request).toHaveBeenNthCalledWith(1, "http://localhost:8080/v1/workspace/info");
    expect(request).toHaveBeenNthCalledWith(2, "http://localhost:8080/v1/models");
  });

  it("routes workspace, model and project queries to the selected Computer", async () => {
    const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
    const client = createHttpClient(request, "http://localhost:8080/");
    await client.workspaceDocs.info({ nodeId: "worker-1" });
    await client.models.list({ nodeId: "worker-1" });
    await client.projects.list({ nodeId: "worker-1" });
    expect(request.mock.calls.map(([url]) => url)).toEqual([
      "http://localhost:8080/v1/workspace/info?nodeId=worker-1",
      "http://localhost:8080/v1/models?nodeId=worker-1",
      "http://localhost:8080/v1/projects?nodeId=worker-1",
    ]);
  });

  it("keeps the selected Computer across directory and document operations", async () => {
    const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
    const client = createHttpClient(request);
    const target = { nodeId: "worker-b" };
    await client.config.get("llm", target);
    await client.config.reload(target);
    await client.fs.directory.read({ path: null, ...target });
    await client.memory.get({ date: "2026-10-11", ...target });
    await client.memory.getEntry({ memoryId: "memory-1", ...target });
    await client.skills.refresh(target);
    await client.workspaceDocs.list({ ...target, agentId: "reviewer" });
    await client.workspaceDocs.get("soul", { ...target, agentId: "reviewer" });
    await client.workspaceDocs.put("soul", { content: "worker document", base_version: { mode: "must_not_exist" } }, { ...target, agentId: "reviewer" });
    expect(request.mock.calls.map(([url]) => url)).toEqual([
      "http://localhost:8080/v1/config/llm?nodeId=worker-b",
      "http://localhost:8080/v1/config/reload?nodeId=worker-b",
      "http://localhost:8080/v1/fs/directory?nodeId=worker-b",
      "http://localhost:8080/v1/memory/files/2026-10-11?nodeId=worker-b",
      "http://localhost:8080/v1/memory/entries/memory-1?nodeId=worker-b",
      "http://localhost:8080/v1/skills/refresh?nodeId=worker-b",
      "http://localhost:8080/v1/workspace/docs?nodeId=worker-b&agentId=reviewer",
      "http://localhost:8080/v1/workspace/docs/soul?nodeId=worker-b&agentId=reviewer",
      "http://localhost:8080/v1/workspace/docs/soul?nodeId=worker-b&agentId=reviewer",
    ]);
  });

  it("reads and writes memory files through request objects", async () => {
    const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({ file: { date: "2026-06-24" } });
    const http: HttpAdapter = { request: request as import("../adapters").HttpAdapter["request"] };
    const streamAdapter: StreamAdapter = {
      stream: vi.fn().mockResolvedValue(undefined),
    };
    const client = new TalosClient(http, streamAdapter, "http://localhost:8080");

    await client.memory.get({ date: "2026-06-24" });
    await client.memory.put({
      date: "2026-06-24",
      content: "# Memory",
      expected_version: "memory-token",
    });

    expect(request).toHaveBeenNthCalledWith(
      1,
      "http://localhost:8080/v1/memory/files/2026-06-24",
    );
    expect(request).toHaveBeenNthCalledWith(
      2,
      "http://localhost:8080/v1/memory/files/2026-06-24",
      {
        method: "PUT",
        body: JSON.stringify({
          date: "2026-06-24",
          content: "# Memory",
          expected_version: "memory-token",
        }),
      },
    );
  });

  it("preserves the selected Computer across environment JSON-RPC methods", async () => {
    const transport = new RecordingTransport();
    const client = new AppServerClient(transport);
    await client.workspaceInfo({ nodeId: "worker-1" });
    await client.listModels({ nodeId: "worker-1" });
    await client.listProjects({ nodeId: "worker-1" });
    expect(transport.requests.map(({ method, params }) => ({ method, params }))).toEqual([
      { method: "workspace/info", params: { nodeId: "worker-1" } },
      { method: "model/list", params: { nodeId: "worker-1" } },
      { method: "project/list", params: { nodeId: "worker-1" } },
    ]);
  });

  it("passes Computer routing through document JSON-RPC without changing content/version", async () => {
    const transport = new RecordingTransport();
    const client = new AppServerClient(transport);
    const target = { nodeId: "worker-b", agentId: "reviewer" };
    await client.configGet("llm", target);
    await client.configReload(target);
    await client.readMemoryFile({ date: "2026-10-11", ...target });
    await client.refreshSkills(target);
    await client.listWorkspaceDocs(target);
    await client.readWorkspaceDoc("soul", target);
    await client.writeWorkspaceDoc("soul", "worker document", "version-1", target);
    expect(transport.requests).toEqual([
      { method: "config/get", params: { path: "llm", ...target } },
      { method: "config/reload", params: target },
      { method: "memory/file/read", params: { date: "2026-10-11", ...target } },
      { method: "skills/refresh", params: target },
      { method: "workspace/doc/list", params: target },
      { method: "workspace/doc/read", params: { kind: "soul", ...target } },
      { method: "workspace/doc/write", params: { kind: "soul", content: "worker document", expected_version: "version-1", ...target } },
    ]);
  });
});


it("exposes owner deletion with the same response over HTTP and JSON-RPC", async () => {
  const response = { nodeId: "worker/old" };
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue(response);
  const browser = createHttpClient(request);
  await expect(browser.computers.delete(response)).resolves.toEqual(response);
  expect(request).toHaveBeenCalledExactlyOnceWith("http://localhost:8080/v1/computers/worker%2Fold", { method: "DELETE" });
  const transport = new RecordingTransport();
  vi.spyOn(transport, "request").mockResolvedValue(response);
  const app = new AppServerClient(transport);
  await expect(app.computers.delete(response)).resolves.toEqual(response);
  expect(transport.request).toHaveBeenCalledWith("computer/delete", response);
});

it("routes the same account-scoped Talo lifecycle through HTTP and JSON-RPC", async () => {
  const response: ManagedWorkerResponse = { enabled: true, instance: null };
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue(response);
  const http = createHttpClient(request);
  const transport = new RecordingTransport();
  const rpcRequest = vi.spyOn(transport, "request").mockResolvedValue(response);
  const rpc = new AppServerClient(transport);
  const action = { instanceId: "talo/1", expectedGeneration: 3 };
  const removal = { ...action, confirmDataLoss: true };
  for (const client of [http.computers, rpc.computers]) {
    await expect(client.readManagedWorker()).resolves.toEqual(response);
    await expect(client.createManagedWorker()).resolves.toEqual(response);
    await expect(client.startManagedWorker(action)).resolves.toEqual(response);
    await expect(client.stopManagedWorker(action)).resolves.toEqual(response);
    await expect(client.resetManagedWorker(action)).resolves.toEqual(response);
    await expect(client.deleteManagedWorker(removal)).resolves.toEqual(response);
  }
  const base = "http://localhost:8080/v1/computers/managed-worker";
  expect(request.mock.calls).toEqual([
    [base],
    [base, { method: "POST", body: "{}" }],
    ...["start", "stop", "reset", "delete"].map((operation) => [
      `${base}/talo%2F1/${operation}`,
      { method: "POST", body: JSON.stringify({ expectedGeneration: 3, ...(operation === "delete" ? { confirmDataLoss: true } : {}) }) },
    ]),
  ]);
  expect(rpcRequest.mock.calls).toEqual([
    ["computer/readManagedWorker", {}],
    ["computer/createManagedWorker", {}],
    ["computer/startManagedWorker", action],
    ["computer/stopManagedWorker", action],
    ["computer/resetManagedWorker", action],
    ["computer/deleteManagedWorker", removal],
  ]);
});

it("forwards AbortSignal to HTTP Computer and Talo reads only when provided", async () => {
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({ enabled: true, instance: null });
  const http = createHttpClient(request);
  const controller = new AbortController();
  await http.computers.read({ nodeId: "worker/1" });
  await http.computers.read({ nodeId: "worker/1" }, controller.signal);
  await http.computers.readManagedWorker(controller.signal);
  expect(request.mock.calls).toEqual([
    ["http://localhost:8080/v1/computers/worker%2F1"],
    ["http://localhost:8080/v1/computers/worker%2F1", { signal: controller.signal }],
    ["http://localhost:8080/v1/computers/managed-worker", { signal: controller.signal }],
  ]);
});

it("applies selected Computer scope once across special and generated endpoints", async () => {
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
  const scoped = createHttpClient(request).forComputer("worker-b");
  await scoped.llm.get();
  await scoped.config.get("llm");
  await scoped.workspaceDocs.get("soul");
  await scoped.models.list();
  await scoped.sessions.list();
  expect(request.mock.calls.map(([url]) => url)).toEqual([
    "http://localhost:8080/v1/llm?nodeId=worker-b",
    "http://localhost:8080/v1/config/llm?nodeId=worker-b",
    "http://localhost:8080/v1/workspace/docs/soul?nodeId=worker-b",
    "http://localhost:8080/v1/models?nodeId=worker-b",
    "http://localhost:8080/v1/sessions?nodeId=worker-b",
  ]);
});

it("issues Worker enrollment at the management root and rejects unsafe or expired codes", async () => {
  const grant = { code: "a".repeat(43), expiresAt: Math.floor(Date.now() / 1000) + 600 };
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValueOnce(grant)
    .mockResolvedValueOnce({ ...grant, code: "'".repeat(43) })
    .mockResolvedValueOnce({ ...grant, expiresAt: 1 });
  const client = createHttpClient(request, "https://talos.test").forComputer("worker-b");
  expect(await client.computers.issueWorkerEnrollment()).toEqual(grant);
  expect(request).toHaveBeenCalledWith("https://talos.test/v1/computers/enrollment", { method: "POST" });
  await expect(client.computers.issueWorkerEnrollment()).rejects.toThrow("Invalid or expired");
  await expect(client.computers.issueWorkerEnrollment()).rejects.toThrow("Invalid or expired");
});
