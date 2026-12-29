import { describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";

import { assertDesktopRendererInvoke } from "./ipc-guard";

describe("desktop Agent and file list IPC guards", () => {
  it("accepts only text or a complete forward reference for Session sends", () => {
    const base = { sessionId: "target", clientRequestId: "request-1" };
    const text = { type: "text", text: "hello" } satisfies AppProtocol.SessionSendInput;
    const turn = { sessionId: "source", turnId: "turn-1" };
    const forward = { type: "forward", turn, messageId: "message-1" } satisfies AppProtocol.SessionSendInput;
    for (const input of [text, forward]) {
      expect(() => assertDesktopRendererInvoke("session/send", { ...base, input })).not.toThrow();
    }
    for (const params of [
      { sessionId: "target", input: text },
      { ...base, input: text, userId: "forged" },
      { ...base, input: { type: "text", text: 42 } },
      { ...base, input: { ...forward, turn: { sessionId: "source" } } },
      { ...base, input: { type: "forward", turn } },
      { ...base, input: { ...forward, text: "replacement" } },
      { ...base, input: { type: "wake" } },
    ]) {
      expect(() => assertDesktopRendererInvoke("session/send", params)).toThrow("Invalid desktop renderer params");
    }
  });

  it("allows provider defaults reads, updates and resets on the addressed computer", () => {
    const nodeId = "local";
    expect(() => assertDesktopRendererInvoke("config/get", { nodeId, path: "agentProviders" })).not.toThrow();
    const update = (value: unknown) => assertDesktopRendererInvoke("config/update", {
      nodeId, value: { type: "agentProviders", value },
    });
    expect(() => update({ providerKind: "kernel", defaults: { permissionMode: "askForApproval" } })).not.toThrow();
    expect(() => update({ providerKind: "codex", defaults: null })).not.toThrow();
    for (const value of [null, { providerKind: "pi" }, { providerKind: "other", defaults: null },
      { providerKind: "constructor", defaults: {} }, { providerKind: "claude", defaults: [] }]) {
      expect(() => update(value)).toThrow("Invalid desktop renderer params");
    }
  });
  it("allows typed file methods without duplicating file business validation", () => {
    expect(() =>
      assertDesktopRendererInvoke("file/upload", {
        request: {
          filename: "diagram.png",
          scope: { type: "personal" },
          tags: [],
          metadata: {},
        },
        dataBase64: "iVBORw==",
      }),
    ).not.toThrow();
    expect(() => assertDesktopRendererInvoke("artifact/publish", {
      request: {
        target: { kind: "talos", sessionId: "s1" },
        filename: "diagram.png",
        clientRequestId: "publish-1",
        title: null,
        deliveryGroup: null,
      },
      dataBase64: "iVBORw==",
    })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("artifact/list", {
      sessionId: "s1", projectId: "p1", withoutProject: false, limit: 20,
    })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("file/list", {})).not.toThrow();
    const serializedListRequest: unknown = JSON.parse(JSON.stringify({
      sessionId: null,
      cursor: null,
      limit: null,
      scope: null,
      tags: null,
    }));
    expect(() => assertDesktopRendererInvoke("file/list", serializedListRequest)).not.toThrow();
    expect(() => assertDesktopRendererInvoke("file/list", { sessionId: "session-1", cursor: "next", limit: 20, scope: { type: "project", projectId: "project-1" }, tags: ["report"] })).not.toThrow();
    for (const params of [
      { sessionId: 4 },
      { cursor: 4 },
      { limit: "20" },
      { scope: { type: "project" } },
      { tags: [1] },
    ]) {
      expect(() => assertDesktopRendererInvoke("file/list", params)).toThrow();
    }
    expect(() => assertDesktopRendererInvoke("file/read", { fileId: "file-1" })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("file/update", { fileId: "file-1", tags: [] })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("file/delete", { fileId: "file-1" })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("file/read", {})).toThrow(
      "Invalid desktop renderer params for method: file/read",
    );
  });

  it("allows Agent management through the Desktop renderer with typed identities", () => {
    const agentRef = { nodeId: "computer-1", agentId: "reviewer" };
    const definition = { agentRef, name: "Reviewer", enabled: true, description: "Reviews changes", avatar: { type: "preset", shape: "orbit", color: "ink" }, modelSelection: null };
    expect(() => assertDesktopRendererInvoke("agent/list", { nodeId: "computer-1", agentId: "reviewer", query: null, cursor: null, limit: 20 })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("agent/read", { agentRef })).not.toThrow();
    for (const providerKind of ["kernel", "codex", "antigravity", "pi", "claude"]) {
      expect(() => assertDesktopRendererInvoke("agent/create", { ...definition, providerKind })).not.toThrow();
    }
    expect(() => assertDesktopRendererInvoke("agent/create", { ...definition, providerKind: "unknown" })).toThrow();
    expect(() => assertDesktopRendererInvoke("agent/update", { ...definition, expectedDefinitionRevision: 2, expectedMetadataRevision: null })).not.toThrow();
    const updateAvatar = (shape: string, material?: string) => assertDesktopRendererInvoke("agent/update", {
      ...definition, expectedDefinitionRevision: 2, avatar: { ...definition.avatar, shape, material },
    });
    for (const shape of ["talosCat", "talosClassic", "forestCourier", "skyPilot", "lightKeeper", "potSprout", "luckyCat", "trailTanuki", "lionDance", "redPanda"]) expect(() => updateAvatar(shape)).not.toThrow();
    expect(() => updateAvatar("octo", "plush")).not.toThrow();
    expect(() => updateAvatar("ghost", "unknown")).toThrow();
    expect(() => assertDesktopRendererInvoke("agent/delete", { agentRef, expectedDefinitionRevision: 2 })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("agent/delete", { agentRef, expectedDefinitionRevision: -1 })).toThrow();
    expect(() => assertDesktopRendererInvoke("agent/read", { agentRef: { agentId: "reviewer" } })).toThrow();
  });
});

describe("desktop Agent Work IPC", () => {
  const agentRef = { nodeId: "local", agentId: "lead" };
  const member = { successorAgentId: "peer", expectedSuccessorRevision: 0 };
  const definition = {
    name: "New", enabled: true, description: "", providerKind: "pi",
    avatar: { type: "preset", shape: "orbit", color: "blue" }, modelSelection: null,
  } as const;
  const newSuccessor = { ...definition, agentId: "new" } satisfies AppProtocol.AgentNewSuccessorSpec;
  const handoff = { agentRef, expectedLeaderRevision: 1 };
  const merge = { agentRef, expectedMetadataRevision: 0, confirm: false };
  const move = { agentRef, expectedMetadataRevision: 2, targetTeamId: "support" };
  const send = { agentRef, clientRequestId: "request-1", text: "hello" };

  it("accepts scoped Team operations, validated successors and direct messages", () => {
    for (const [method, params] of [
      ["agentTeam/list", {}], ["agentTeam/list", { nodeId: "local" }],
      ["agentTeam/create", { nodeId: null, teamId: "support", name: "Support" }],
      ["agent/list", { teamId: "support" }], ["agent/create", { ...definition, agentRef, teamId: "support" }],
      ["agent/handoff", { ...handoff, ...member }], ["agent/handoff", { ...handoff, newSuccessor }],
      ["agent/merge", { ...merge, ...member }], ["agent/merge", { ...merge, newSuccessor, confirm: true }],
      ["agent/moveTeam", { ...move, successorAgentId: null, expectedSuccessorRevision: null }],
      ["agent/moveTeam", { ...move, ...member }], ["agent/send", send],
    ] as const) {
      expect(() => assertDesktopRendererInvoke(method, params)).not.toThrow();
    }
  });

  it("rejects invalid scope, ambiguous successors, unsafe revisions and forged authority", () => {
    for (const [method, params] of [
      ["agentTeam/list", { nodeId: 42 }], ["agentTeam/create", { name: " " }],
      ["agentTeam/create", { name: "Team", userId: "other" }],
      ["agent/list", { teamId: false }], ["agent/create", { ...definition, agentRef, teamId: [] }],
      ["agent/handoff", handoff], ["agent/handoff", { ...handoff, ...member, newSuccessor }],
      ["agent/handoff", { ...handoff, newSuccessor: { ...newSuccessor, providerKind: "other" } }],
      ["agent/merge", { ...merge, ...member, confirm: "yes" }],
      ["agent/merge", { ...merge, ...member, expectedMetadataRevision: -1 }],
      ["agent/moveTeam", { ...move, successorAgentId: "peer" }],
      ["agent/moveTeam", { ...move, ...member, expectedSuccessorRevision: 2 ** 53 }],
      ["agent/send", { ...send, text: 1 }], ["agent/send", { ...send, origin: "agent" }],
    ] as const) {
      expect(() => assertDesktopRendererInvoke(method, params)).toThrow("Invalid desktop renderer params");
    }
  });

  it("scopes public exchange and delegation actions to their required identifiers", () => {
    const activity = (action: unknown) => assertDesktopRendererInvoke("session/activity", { sessionId: "primary", action });
    for (const action of [{ type: "delegations" }, { type: "exchange", requestId: "one" }, { type: "cancelDelegation", id: "two" }]) {
      expect(() => activity(action)).not.toThrow();
    }
    for (const action of [{ type: "delegations", id: "other" }, { type: "exchange", requestId: " " },
      { type: "exchange", requestId: "one", userId: "other" }, { type: "cancelDelegation", id: 1 }]) {
      expect(() => activity(action)).toThrow("Invalid desktop renderer params");
    }
  });
});
