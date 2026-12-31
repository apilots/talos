import { createHttpClient } from "./http-client.fixture";
import { describe, expect, it, vi } from "vitest";
import { TalosClient } from "../client";
import { AppServerClient } from "../app-server";
import type { HttpAdapter, StreamAdapter } from "../adapters";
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

  it("ends sibling Computer streams on logout and gives new subscriptions a fresh signal", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({ success: true });
    const stream = vi.fn<StreamAdapter["stream"]>().mockResolvedValue(undefined);
    const root = new TalosClient({ request: request as HttpAdapter["request"] }, { stream }, "https://talos.test");
    const scoped = root.forComputer("computer-a");
    await scoped.turns.events("session", undefined, () => undefined);
    await root.forComputer("computer-b").auth.logout();
    await scoped.turns.events("next", undefined, () => undefined);
    expect(stream.mock.calls.map(([, options]) => options.signal?.aborted)).toEqual([true, false]);
    expect(request).toHaveBeenCalledExactlyOnceWith("https://talos.test/v1/auth/logout", { method: "POST" });
  });

  it("keeps File conversion on the selected Computer and Session paths on their saved owner", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const client = createHttpClient(request, "https://talos.test").forComputer("computer-b");
    await client.files.preview.prepare({ source: { kind: "file", fileId: "report" } });
    await client.forComputer("computer-c").files.preview.prepare({ source: { kind: "file", fileId: "report", nodeId: "computer-c" } });
    await client.files.preview.prepare({ source: { kind: "sessionPath", sessionId: "saved", path: "report.docx" } });
    expect(request.mock.calls[1][1]?.headers).toEqual({ "x-talos-computer": "computer-c" });
    expect(request.mock.calls.map(([, options]) => JSON.parse(options!.body as string) as unknown)).toEqual([
      { source: { kind: "file", fileId: "report", nodeId: "computer-b" } },
      { source: { kind: "file", fileId: "report", nodeId: "computer-c" } },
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

  it("targets the same Computer for Agent Provider configuration over HTTP and JSON-RPC", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const http = createHttpClient(request);
    const transport = new RecordingTransport();
    const rpc = new AppServerClient(transport);
    const target = { nodeId: "computer-b" };
    const value = { type: "agentProviders", value: { providerKind: "codex", defaults: null } } as const;
    await http.config.get("agentProviders", target);
    await http.config.update(value, target);
    request.mockResolvedValueOnce({ success: true });
    expect(await http.config.delete("agentProviders", target)).toEqual({ success: true });
    await rpc.configGet("agentProviders", target);
    await rpc.configUpdate(value, target);
    await rpc.configDelete("agentProviders", target);
    expect(request.mock.calls).toEqual([
      ["http://localhost:8080/v1/config/agentProviders?nodeId=computer-b"],
      ["http://localhost:8080/v1/config?nodeId=computer-b", { method: "PUT", body: JSON.stringify(value) }],
      ["http://localhost:8080/v1/app/request", {
        method: "POST",
        body: JSON.stringify({ method: "config/delete", params: { path: "agentProviders", ...target } }),
      }],
    ]);
    expect(transport.requests).toEqual([
      { method: "config/get", params: { path: "agentProviders", ...target } },
      { method: "config/update", params: { value, ...target } },
      { method: "config/delete", params: { path: "agentProviders", ...target } },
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
    await client.workspaceDocs.info({ nodeId: "computer-1" });
    await client.models.list({ nodeId: "computer-1" });
    await client.projects.list({ nodeId: "computer-1" });
    expect(request.mock.calls.map(([url]) => url)).toEqual([
      "http://localhost:8080/v1/workspace/info?nodeId=computer-1",
      "http://localhost:8080/v1/models?nodeId=computer-1",
      "http://localhost:8080/v1/projects?nodeId=computer-1",
    ]);
  });

  it("keeps the selected Computer across directory and document operations", async () => {
    const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
    const client = createHttpClient(request);
    const target = { nodeId: "computer-b" };
    await client.config.get("llm", target);
    await client.config.reload(target);
    await client.fs.directory.read({ path: null, ...target });
    await client.memory.get({ date: "2026-10-11", ...target });
    await client.memory.getEntry({ memoryId: "memory-1", ...target });
    await client.skills.refresh(target);
    await client.workspaceDocs.list({ ...target, agentId: "reviewer" });
    await client.workspaceDocs.get("identity", { ...target, agentId: "reviewer" });
    await client.workspaceDocs.put("identity", { content: "computer document", base_version: { mode: "must_not_exist" } }, { ...target, agentId: "reviewer" });
    expect(request.mock.calls.map(([url]) => url)).toEqual([
      "http://localhost:8080/v1/config/llm?nodeId=computer-b",
      "http://localhost:8080/v1/config/reload?nodeId=computer-b",
      "http://localhost:8080/v1/fs/directory?nodeId=computer-b",
      "http://localhost:8080/v1/memory/files/2026-10-11?nodeId=computer-b",
      "http://localhost:8080/v1/memory/entries/memory-1?nodeId=computer-b",
      "http://localhost:8080/v1/skills/refresh?nodeId=computer-b",
      "http://localhost:8080/v1/workspace/docs?nodeId=computer-b&agentId=reviewer",
      "http://localhost:8080/v1/workspace/docs/identity?nodeId=computer-b&agentId=reviewer",
      "http://localhost:8080/v1/workspace/docs/identity?nodeId=computer-b&agentId=reviewer",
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
    await client.workspaceInfo({ nodeId: "computer-1" });
    await client.listModels({ nodeId: "computer-1" });
    await client.listProjects({ nodeId: "computer-1" });
    expect(transport.requests.map(({ method, params }) => ({ method, params }))).toEqual([
      { method: "workspace/info", params: { nodeId: "computer-1" } },
      { method: "model/list", params: { nodeId: "computer-1" } },
      { method: "project/list", params: { nodeId: "computer-1" } },
    ]);
  });

  it("passes Computer routing through document JSON-RPC without changing content/version", async () => {
    const transport = new RecordingTransport();
    const client = new AppServerClient(transport);
    const target = { nodeId: "computer-b", agentId: "reviewer" };
    await client.configGet("llm", target);
    await client.configReload(target);
    await client.readMemoryFile({ date: "2026-10-11", ...target });
    await client.refreshSkills(target);
    await client.listWorkspaceDocs(target);
    await client.readWorkspaceDoc("identity", target);
    await client.writeWorkspaceDoc("identity", "computer document", "version-1", target);
    expect(transport.requests).toEqual([
      { method: "config/get", params: { path: "llm", ...target } },
      { method: "config/reload", params: target },
      { method: "memory/file/read", params: { date: "2026-10-11", ...target } },
      { method: "skills/refresh", params: target },
      { method: "workspace/doc/list", params: target },
      { method: "workspace/doc/read", params: { kind: "identity", ...target } },
      { method: "workspace/doc/write", params: { kind: "identity", content: "computer document", expected_version: "version-1", ...target } },
    ]);
  });
});


it("exposes owner deletion with the same response over HTTP and JSON-RPC", async () => {
  const response = { nodeId: "computer/old" };
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue(response);
  const browser = createHttpClient(request);
  await expect(browser.computers.delete(response)).resolves.toEqual(response);
  expect(request).toHaveBeenCalledExactlyOnceWith("http://localhost:8080/v1/computers/computer%2Fold", { method: "DELETE" });
  const transport = new RecordingTransport();
  vi.spyOn(transport, "request").mockResolvedValue(response);
  const app = new AppServerClient(transport);
  await expect(app.computers.delete(response)).resolves.toEqual(response);
  expect(transport.request).toHaveBeenCalledWith("computer/delete", response);
});

it("forwards AbortSignal to HTTP Computer reads only when provided", async () => {
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
  const http = createHttpClient(request);
  const controller = new AbortController();
  await http.computers.read({ nodeId: "computer/1" });
  await http.computers.read({ nodeId: "computer/1" }, controller.signal);
  expect(request.mock.calls).toEqual([
    ["http://localhost:8080/v1/computers/computer%2F1"],
    ["http://localhost:8080/v1/computers/computer%2F1", { signal: controller.signal }],
  ]);
});

it("separates HTTP host identity from the local Computer record used by the composer", async () => {
  const local = { nodeId: "local", available: true, displayName: "Renamed" };
  const request = vi.fn().mockResolvedValueOnce({ nodeId: "local" })
    .mockResolvedValueOnce({ data: [{ nodeId: "other" }], nextCursor: "more" })
    .mockResolvedValueOnce({ data: [local] })
    .mockResolvedValueOnce({ data: [] });
  const http = createHttpClient(request);
  const signal = new AbortController().signal;
  await expect(http.computers.local()).resolves.toEqual({ nodeId: "local" });
  await expect(http.computers.read({ nodeId: "local" }, signal)).resolves.toEqual(local);
  expect(request.mock.calls[0][0]).toMatch(/computers\/local$/);
  expect(request.mock.calls[1]).toEqual([expect.stringMatching(/computers\?/), { signal }]);
  expect(request.mock.calls[2]).toEqual([expect.stringContaining("cursor=more"), { signal }]);
  await expect(http.computers.read({ nodeId: "local" })).rejects.toMatchObject({ code: "resourceNotFound" });
});

it("applies selected Computer scope once across special and generated endpoints", async () => {
  const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
  const scoped = createHttpClient(request).forComputer("computer-b");
  await scoped.llm.get();
  await scoped.config.get("llm");
  await scoped.workspaceDocs.get("identity");
  await scoped.models.list({ nodeId: "computer-b" });
  await scoped.sessions.list();
  expect(request.mock.calls.map(([url]) => url)).toEqual([
    "http://localhost:8080/v1/llm?nodeId=computer-b",
    "http://localhost:8080/v1/config/llm?nodeId=computer-b",
    "http://localhost:8080/v1/workspace/docs/identity?nodeId=computer-b",
    "http://localhost:8080/v1/models?nodeId=computer-b",
    "http://localhost:8080/v1/sessions?nodeId=computer-b",
  ]);
});
