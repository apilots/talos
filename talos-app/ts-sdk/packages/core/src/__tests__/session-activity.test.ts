import { expect, it, vi } from "vitest";

import type { HttpAdapter } from "../adapters";
import { AppServerClient } from "../app-server";
import { TalosClient } from "../client";
import type { AgentSessionActivityEvent } from "../types";
import { RecordingTransport } from "./app-server.fixture";

it("reads session activity and preserves generation and typed cancellation targets over HTTP", async () => {
  const snapshot: AgentSessionActivityEvent = {
    cursor: { sessionId: "session/one", generation: 12, offset: 4 },
    occurredAt: 1,
    activity: { foreground: "idle", messages: [], messagesTruncated: false, connection: "connected", presentation: { plans: [], usage: null, notices: [], compactions: [] }, background: [], tools: [], terminals: [], children: [], pendingActions: [] },
  };
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue(snapshot);
  const client = new TalosClient({ request: request as HttpAdapter["request"] }, { stream: vi.fn().mockResolvedValue(undefined) }, "http://localhost:8080");

  await expect(client.sessions.activity({ sessionId: "session/one" })).resolves.toEqual(snapshot);
  await client.sessions.cancelActivity({ sessionId: "session/one", generation: 12, target: { type: "terminal", terminalId: "terminal", scope: { type: "root" } } });
  await client.sessions.cancelActivity({ sessionId: "session/one", generation: 12, target: { type: "foreground" } });
  await client.sessions.respondActivity({ sessionId: "session/one", generation: 12, actionId: "permission", response: { type: "externalPermission", response: { type: "cancelled" } } });

  expect(request.mock.calls).toEqual([
    ["http://localhost:8080/v1/sessions/session%2Fone/activity"],
    ["http://localhost:8080/v1/sessions/session%2Fone/activity/cancel", { method: "POST", body: JSON.stringify({ generation: 12, target: { type: "terminal", terminalId: "terminal", scope: { type: "root" } } }) }],
    ["http://localhost:8080/v1/sessions/session%2Fone/activity/cancel", { method: "POST", body: JSON.stringify({ generation: 12, target: { type: "foreground" } }) }],
    ["http://localhost:8080/v1/sessions/session%2Fone/activity/respond", { method: "POST", body: JSON.stringify({ generation: 12, actionId: "permission", response: { type: "externalPermission", response: { type: "cancelled" } } }) }],
  ]);
});

it("maps desktop activity and cancellation to the same typed Session operations", async () => {
  const transport = new RecordingTransport();
  const client = new AppServerClient(transport);
  await client.getSessionActivity({ sessionId: "session" });
  await client.cancelSessionActivity({ sessionId: "session", generation: 12, target: { type: "toolCall", toolCallId: "tool", scope: { type: "root" } } });
  await client.cancelSessionActivity({ sessionId: "session", generation: 12, target: { type: "foreground" } });
  await client.respondSessionActivity({ sessionId: "session", generation: 12, actionId: "permission", response: { type: "externalPermission", response: { type: "selectedOption", optionId: "allow" } } });

  expect(transport.requests).toEqual([
    { method: "session/activity", params: { sessionId: "session" } },
    { method: "session/cancelActivity", params: { sessionId: "session", generation: 12, target: { type: "toolCall", toolCallId: "tool", scope: { type: "root" } } } },
    { method: "session/cancelActivity", params: { sessionId: "session", generation: 12, target: { type: "foreground" } } },
    { method: "session/respondActivity", params: { sessionId: "session", generation: 12, actionId: "permission", response: { type: "externalPermission", response: { type: "selectedOption", optionId: "allow" } } } },
  ]);
});
