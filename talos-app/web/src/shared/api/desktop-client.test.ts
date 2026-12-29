import { describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";
import { bridgeWithInvoke, bridgeWithResponses } from "./desktop-client.test-support";

import { createDesktopTalosClient } from "./desktop-client";

describe("createDesktopTalosClient", () => {
  it("preserves the selected Computer across directory, environment and metadata calls", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const client = createDesktopTalosClient(bridgeWithInvoke(function <T>(method: AppProtocol.ClientMethod, params?: unknown): Promise<T> {
      calls.push({ method, params }); return Promise.resolve({} as T);
    }));
    const target = { nodeId: "computer-b" };
    await client.fs.directory.read({ path: null, ...target });
    await client.fs.directory.create({ parent: "/workspace", name: "project", ...target });
    await client.models.list(target);
    await client.projects.list(target);
    await client.sessions.list({ projectId: null, limit: null, offset: null, ...target });
    await client.workspaceDocs.info(target);
    await client.config.get("webSearch", target);
    expect(calls).toHaveLength(7);
    for (const call of calls) expect(call.params).toMatchObject(target);
  });

  it("submits typed Turn input through the app-server transport", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
      calls.push({ method, params });
      return Promise.resolve({
        requestId: "request-1",
        identity: { sessionId: "session-1", turnId: "turn-1" },
        messageId: "message-1",
      } as T);
    });
    const client = createDesktopTalosClient(bridge);
    const request: AppProtocol.SubmitTurnInputRequest = {
      identity: { sessionId: "session-1", turnId: "turn-1" },
      input: {
        type: "userActionResponse",
        actionId: "action-1",
        response: { type: "question", response: { type: "selectedOption", optionId: "yes" } },
      },
      clientRequestId: null,
    };

    await client.turns.input(request);

    const withdrawal = { identity: request.identity, messageId: "message-1", clientRequestId: "withdraw-1" };
    await client.turns.withdrawInput(withdrawal);
    expect(calls).toEqual([{ method: "turn/input", params: request }, { method: "turn/withdrawInput", params: withdrawal }]);
  });

  it("forwards request-object params without nesting session and project ids", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
        calls.push({ method, params });
        if (method === "session/get") {
          return Promise.resolve({ session: { id: "session-1" } } as T);
        }
        if (method === "session/subagents") {
          return Promise.resolve({ data: [], nextCursor: "page-2" } as T);
        }
        if (method === "session/history") {
          return Promise.resolve({
            data: [],
            nextCursor: null,
            lastStableEventId: null,
          } as T);
        }
        if (method === "session/active_turn") {
          return Promise.resolve({ activeTurn: null, latestEventId: null } as T);
        }
        if (method === "session/close" || method === "project/delete") {
          return Promise.resolve({ success: true } as T);
        }
        return Promise.reject(new Error(`unexpected method: ${method} ${JSON.stringify(params)}`));
    });
    const client = createDesktopTalosClient(bridge);

    await client.sessions.get({ sessionId: "session-1" });
    await expect(
      client.sessions.history({ sessionId: "session-1", cursor: null, limit: null }),
    ).resolves.toEqual({ data: [], nextCursor: null, lastStableEventId: null });
    await expect(client.sessions.activeTurn({ sessionId: "session-1" })).resolves.toEqual({
      activeTurn: null,
      latestEventId: null,
    });
    await expect(client.sessions.subagents({ sessionId: "session-1", cursor: null, limit: 32 }))
      .resolves.toEqual({ data: [], nextCursor: "page-2" });
    await expect(client.sessions.close({ sessionId: "session-1" })).resolves.toEqual({ success: true });
    await client.projects.delete({ project_id: "project-1" });

    expect(calls).toEqual([
      { method: "session/get", params: { sessionId: "session-1" } },
      {
        method: "session/history",
        params: { sessionId: "session-1", cursor: null, limit: null },
      },
      { method: "session/active_turn", params: { sessionId: "session-1" } },
      { method: "session/subagents", params: { sessionId: "session-1", cursor: null, limit: 32 } },
      { method: "session/close", params: { sessionId: "session-1" } },
      { method: "project/delete", params: { project_id: "project-1" } },
    ]);
  });

  it("keeps desktop fs, memory, and workspace document response envelopes aligned with HTTP client", async () => {
    const bridge = bridgeWithResponses({
      "workspace/info": { workspaceId: "team", rootPrefix: "/srv/team", userWorkspaceDir: "/srv/team/alice" },
      "fs/directory/read": {
            directory: {
              path: "/tmp/project",
              parent: "/tmp",
              entries: [],
              readable: true,
              writable: true,
            },
      },
      "memory/file/read": {
            file: {
              date: "2026-06-24",
              section_count: 1,
              content: "# Memory",
              updated_at: 1776393847462,
              version_token: "memory-token",
            },
      },
      "memory/file/write": {
            file: {
              date: "2026-06-24",
              section_count: 1,
              content: "# Updated memory",
              updated_at: 1776393847463,
              version_token: "memory-token-2",
            },
      },
      "workspace/doc/read": {
            doc: {
              kind: "memory",
              path: "MEMORY.md",
              exists: true,
              content: "# Workspace memory",
              updated_at: 1776393847462,
              version_token: "doc-token",
            },
      },
      "workspace/doc/write": {
            doc: {
              kind: "memory",
              path: "MEMORY.md",
              exists: true,
              content: "# Updated workspace memory",
              updated_at: 1776393847463,
              version_token: "doc-token-2",
            },
      },
    });
    const client = createDesktopTalosClient(bridge);

    await expect(client.fs.directory.read({ path: "/tmp/project" })).resolves.toMatchObject({ directory: { path: "/tmp/project" } });
    await expect(client.memory.get({ date: "2026-06-24" })).resolves.toMatchObject({ file: { content: "# Memory" } });
    await expect(client.memory.put({
      date: "2026-06-24",
      content: "# Updated memory",
      expected_version: "memory-token",
    })).resolves.toMatchObject({ file: { version_token: "memory-token-2" } });
    await expect(client.workspaceDocs.info()).resolves.toEqual({ workspaceId: "team", rootPrefix: "/srv/team", userWorkspaceDir: "/srv/team/alice" });
    await expect(client.workspaceDocs.get("memory")).resolves.toMatchObject({ doc: { content: "# Workspace memory" } });
    await expect(client.workspaceDocs.put("memory", {
      content: "# Updated workspace memory",
      base_version: { mode: "match", version_token: "doc-token" },
    })).resolves.toMatchObject({ doc: { version_token: "doc-token-2" } });
  });

  it("passes memory search filters to the desktop bridge", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
        calls.push({ method, params });
        if (method === "memory/search") {
          return Promise.resolve({ data: [] } as T);
        }
        return Promise.reject(new Error(`unexpected method: ${method}`));
    });
    const client = createDesktopTalosClient(bridge);

    await client.memory.search({
      query: "memory",
      limit: 5,
      sinceAt: 1,
      untilAt: 2,
    });

    expect(calls).toEqual([
      {
        method: "memory/search",
        params: {
          query: "memory",
          limit: 5,
          sinceAt: 1,
          untilAt: 2,
        },
      },
    ]);
  });

  it("passes memory file request objects to the desktop bridge", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
        calls.push({ method, params });
        if (method === "memory/file/read") {
          return Promise.resolve({ file: { date: "2026-06-24", content: "# Memory" } } as T);
        }
        if (method === "memory/file/write") {
          return Promise.resolve({ file: { date: "2026-06-24", content: "# Updated memory" } } as T);
        }
        return Promise.reject(new Error(`unexpected method: ${method}`));
    });
    const client = createDesktopTalosClient(bridge);

    await client.memory.get({ date: "2026-06-24" });
    await client.memory.put({
      date: "2026-06-24",
      content: "# Updated memory",
      expected_version: "memory-token",
    });
    await client.memory.put({
      date: "2026-06-25",
      content: "# New memory",
    });

    expect(calls).toEqual([
      { method: "memory/file/read", params: { date: "2026-06-24" } },
      {
        method: "memory/file/write",
        params: {
          date: "2026-06-24",
          content: "# Updated memory",
          expected_version: "memory-token",
        },
      },
      {
        method: "memory/file/write",
        params: {
          date: "2026-06-25",
          content: "# New memory",
        },
      },
    ]);
  });

  it("forwards the canonical start-turn request without source metadata", async () => {
    const calls: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
    const bridge = bridgeWithInvoke(function <T>(
      method: AppProtocol.ClientMethod,
      params?: unknown,
    ): Promise<T> {
        calls.push({ method, params });
        if (method === "turn/start") {
          return Promise.resolve({
            requestId: "req-1",
            messageId: "message-1",
            sessionId: "session-1",
            turnId: "turn-1",
            status: "accepted",
          } as T);
        }
        return Promise.reject(new Error(`unexpected method: ${method}`));
    });
    const client = createDesktopTalosClient(bridge);

    await client.turns.start({
      providerKind: "kernel",
      sessionId: "session-1",
      input: { content: [{ type: "text", text: "hello" }] },
      modelSelection: {
        modelRef: { provider: "bailian", id: "kimi-k2.5" },
        reasoningEffort: null,
      },
      userPermissionMode: null,
      projectId: null,
      currentDirectory: null,
      clientRequestId: null,
    });

    expect(calls).toEqual([
      {
        method: "turn/start",
        params: expect.objectContaining({
          providerKind: "kernel",
          sessionId: "session-1",
          modelSelection: {
            modelRef: { provider: "bailian", id: "kimi-k2.5" },
            reasoningEffort: null,
          },
        }) as unknown,
      },
    ]);
  });

});
