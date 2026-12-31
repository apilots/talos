import { createHttpClient } from "./http-client.fixture";
import { describe, expect, it, vi } from "vitest";

import { GATEWAY_HTTP_ROUTES } from "../generated/gateway-client";
import type { HttpAdapter } from "../adapters";

describe("TalosClient", () => {
  it.each(Object.entries(GATEWAY_HTTP_ROUTES))("dispatches %s through the public client", async (operation, [verb, path]) => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({ success: true });
    const client = createHttpClient(request).forComputer("computer-a");
    // Map public naming differences only. The generated catalog supplies the operations and wire routes.
    const groups: Record<string, Record<string, unknown>> = {
      agent: client.agents, agentProvider: client.agentProviders, agentTeam: client.agentTeams,
      automation: client.automation, builtinJob: client.builtinJobs, computer: client.computers,
      profile: client.profile, trajectory: client.trajectory, session: client.sessions, project: client.projects,
      "git/worktree": { manage: client.fs.gitWorktree }, "git/checkout": { read: client.fs.gitCheckout },
      "git/worktree/inventory": { list: client.fs.gitWorktreeInventoryList, remove: client.fs.gitWorktreeInventoryRemove },
      "fs/directory": client.fs.directory, turn: { ...client.turns, interrupt: client.sessions.cancel },
      messageQueue: client.messageQueue, model: client.models, config: client.config, file: client.files,
      "memory/file": { list: client.memory.list, read: client.memory.get, write: client.memory.put },
      "memory/entry": { list: client.memory.listEntries }, memory: { search: client.memory.search, get: client.memory.getEntry },
      workspace: client.workspaceDocs, "workspace/doc": client.workspaceDocs, skills: client.skills,
      "plugin/source": client.plugin.sources, plugin: client.plugin, browser: client.browser, desktop: client.desktop,
      "mcp/server": client.mcp, "mcp/server/credentials": { update: client.mcp.updateCredentials },
      "mcp/server/auth": { start: client.mcp.startAuthentication, read: client.mcp.readAuthentication },
      auth: client.auth, user: client.user,
    };
    const split = operation.lastIndexOf("/");
    const call = groups[operation.slice(0, split)][operation.slice(split + 1)] as (params: object) => Promise<unknown>;
    const params = { nodeId: "computer-a", computerId: "computer-a", agentRef: { nodeId: "computer-a", agentId: "a/b" },
      sessionId: "a/b", project_id: "a/b", fileId: "a/b", memoryId: "a/b", date: "a/b" };
    await call(params);
    expect(request).toHaveBeenCalledTimes(1);
    const [[url, options]] = request.mock.calls;
    expect(options?.method ?? "GET").toBe(verb);
    expect(new URL(url).pathname).toBe(path.replace("{nodeId}", params.nodeId).replace(/\{[^}]+\}/g, "a%2Fb"));
    const central = /^(auth|user|computer)\//.test(operation);
    expect(options?.headers?.["x-talos-computer"]).toBe(central ? undefined : params.nodeId);
  });

  it("routes Side listing and submission to the selected Computer and encoded root", async () => {
    const request = vi.fn().mockResolvedValue({ data: [], nextCursor: null });
    const client = createHttpClient(request).forComputer("computer-1");
    await client.sessions.subagents({ sessionId: "root/a", cursor: "next+page", limit: 32, sides: true });
    expect(request).toHaveBeenCalledExactlyOnceWith(
      "http://localhost:8080/v1/sessions/root%2Fa/subagents?cursor=next%2Bpage&limit=32&sides=true",
      { headers: { "x-talos-computer": "computer-1" } },
    );
    const question = { sessionId: "root/a", sideId: null, clientRequestId: "first", input: { content: [{ type: "text" as const, text: "Progress?" }] },
    };
    request.mockResolvedValue({ sessionId: "child", turnId: "turn" });
    await client.sessions.sideChat(question);
    expect(request).toHaveBeenLastCalledWith("http://localhost:8080/v1/sessions/root%2Fa/side-chat", {
      method: "POST", headers: { "x-talos-computer": "computer-1" }, body: JSON.stringify(question),
    });
  });

  it("preserves history sort and cursor in the HTTP request", async () => {
    const request = vi.fn().mockResolvedValue({ data: [], nextCursor: null, lastStableEventId: null });
    const client = createHttpClient(request);
    await client.sessions.history({ sessionId: "session-1", cursor: "history_desc_100_50", limit: 20, sort: "desc" });
    expect(request).toHaveBeenCalledExactlyOnceWith("http://localhost:8080/v1/sessions/session-1/history?cursor=history_desc_100_50&limit=20&sort=desc");
  });

  it("lists the account Computer directory with unchanged filters and optional cancellation", async () => {
    const directory = { data: [{ nodeId: "computer-1" }], nextCursor: null, total: 1 };
    const request = vi.fn().mockResolvedValue(directory);
    const client = createHttpClient(request, "http://localhost:8080/");
    const controller = new AbortController();

    expect(await client.computers.list()).toEqual(directory);
    expect(request).toHaveBeenNthCalledWith(1, "http://localhost:8080/v1/computers");
    expect(await client.computers.list({ query: "My Computer", cursor: "next/page", limit: 20 }, controller.signal)).toEqual(directory);
    expect(request).toHaveBeenNthCalledWith(
      2,
      "http://localhost:8080/v1/computers?query=My+Computer&cursor=next%2Fpage&limit=20",
      { signal: controller.signal },
    );
  });

  it("propagates cancellation of a pending Computer list to the HTTP adapter", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockImplementation((_url, options) => new Promise((_resolve, reject) => {
      options!.signal!.addEventListener("abort", () => reject(new DOMException("The operation was aborted.", "AbortError")), { once: true });
    }));
    const client = createHttpClient(request);
    const controller = new AbortController();
    const pending = client.computers.list({}, controller.signal);
    const aborted = expect(pending).rejects.toMatchObject({ name: "AbortError" });

    controller.abort();

    await aborted;
  });

  it("reads and writes llm config through the user config route", async () => {
    const request = vi.fn().mockResolvedValue({ provider: "anthropic", model: "claude-sonnet-4" });
    const client = createHttpClient(request, "http://localhost:8080/");
    const config = { provider: "anthropic", model: "claude-sonnet-4" } as never;

    await client.llm.get();
    await client.llm.update(config);

    expect(request).toHaveBeenNthCalledWith(1, "http://localhost:8080/v1/llm");
    expect(request).toHaveBeenNthCalledWith(2, "http://localhost:8080/v1/llm", {
      method: "PUT",
      body: JSON.stringify(config),
    });
  });

  it("uses shared turn retry request for business retry execution", async () => {
    const request = vi.fn().mockResolvedValue({
      requestId: "req-1",
      messageId: "msg-2",
      sessionId: "session-1",
      turnId: "turn-2",
      status: "accepted",
    });
    const client = createHttpClient(request);

    await client.turns.retry({
      sessionId: "session-1",
      clientMessageId: "client-1",
      retryOfMessageId: "msg-1",
      input: { content: [{ type: "text", text: "retry" }] },
    });

    expect(request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/turns/retry",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          sessionId: "session-1",
          clientMessageId: "client-1",
          retryOfMessageId: "msg-1",
          input: { content: [{ type: "text", text: "retry" }] },
        }),
      }),
    );
  });

  it("uses the dedicated close route for session shutdown", async () => {
    const request = vi.fn().mockResolvedValue({ success: true });
    const client = createHttpClient(request);

    await client.sessions.close({ sessionId: "session-1" });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/sessions/session-1/close", {
      method: "POST",
    });
  });

  it("reads the active turn recovery snapshot", async () => {
    const request = vi.fn().mockResolvedValue({
      latestEventId: "ev_00000000000000000007",
      activeTurn: {
        identity: { sessionId: "session-1", turnId: "turn-1" },
        initialMessageId: "msg-1",
        state: "waitingForInput",
        lastEventId: "ev_00000000000000000007",
        updatedAt: 123,
      },
    });
    const client = createHttpClient(request);

    const activeTurn = await client.sessions.activeTurn({ sessionId: "session-1" });

    expect(request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/sessions/session-1/active-turn",
    );
    expect(activeTurn.activeTurn).toMatchObject({
      identity: { sessionId: "session-1", turnId: "turn-1" },
      state: "waitingForInput",
    });
  });

  it("reads timeline recovery snapshots through the sessions SDK", async () => {
    const request = vi.fn().mockResolvedValue({
      replay: {
        events: [],
        highWaterMarkEventId: null,
        nextCursor: null,
        lastEventSeq: 0,
        cursorStatus: "fromBeginning",
      },
      activeTurn: null,
    });
    const client = createHttpClient(request);

    const response = await client.sessions.recoverTimeline({
      sessionId: "session-1",
      afterEventId: "ev_00000000000000000001",
      replayLimit: 100,
    });

    expect(request).toHaveBeenCalledWith(
      "http://localhost:8080/v1/sessions/session-1/timeline/recovery?after_event_id=ev_00000000000000000001&limit=100",
    );
    expect(response.replay.events).toEqual([]);
  });

  it("posts project creation to the project collection route", async () => {
    const request = vi.fn().mockResolvedValue({
      project: {
        project_id: "project-1",
        name: "repo",
        directory: "/repo",
        created_at: 1,
        updated_at: 1,
        session_count: 0,
      },
    });
    const client = createHttpClient(request);

    await client.projects.create({ name: "repo", directory: "/repo" });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/projects", {
      method: "POST",
      body: JSON.stringify({ name: "repo", directory: "/repo" }),
    });
  });

  it("sends project deletion to the project resource route", async () => {
    const request = vi.fn().mockResolvedValue({ success: true });
    const client = createHttpClient(request);

    await client.projects.delete({ project_id: "project-1" });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/projects/project-1", {
      method: "DELETE",
    });
  });

  it("serializes session query parameters on the sessions list url", async () => {
    const request = vi.fn().mockResolvedValue({ results: [] });
    const client = createHttpClient(request);

    await client.sessions.list({ projectId: "project-1", limit: null, offset: null });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/sessions?projectId=project-1");
  });

  it("writes workspace docs through the workspace docs route", async () => {
    const request = vi.fn().mockResolvedValue({
      kind: "memory",
      path: "MEMORY.md",
      exists: true,
      content: "body",
      updated_at: 1,
      version_token: "v1",
    });
    const client = createHttpClient(request);

    await client.workspaceDocs.put("memory", {
      content: "body",
      base_version: { mode: "must_not_exist" },
    });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/workspace/docs/memory", {
      method: "PUT",
      body: JSON.stringify({
        content: "body",
        base_version: { mode: "must_not_exist" },
      }),
    });
  });
});
