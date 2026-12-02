import { expect, it, vi } from "vitest";

import type { HttpAdapter } from "../adapters";
import { AppServerClient } from "../app-server";
import { TalosClient } from "../client";
import type { NativeSessionRequest, SessionCreateRequest } from "../types";
import { RecordingTransport } from "./app-server.fixture";

const creation: SessionCreateRequest = {
  nodeId: null, sessionId: "empty-destination", modelSelection: null,
  userPermissionMode: null, projectId: null, currentDirectory: "/workspace",
};
const native: NativeSessionRequest = {
  sessionId: "empty/destination",
  command: {
    type: "fork",
    target: { type: "listEntry", sessionId: "native-source", pageCursor: "", archived: "only" },
    cursorId: "announced-cursor",
    configOptions: [{ configId: "enabled", value: { type: "boolean", value: false } }],
  },
};

it("routes empty creation and typed native management through their HTTP owners", async () => {
  const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue(undefined);
  const client = new TalosClient({ request: request as HttpAdapter["request"] }, { stream: vi.fn().mockResolvedValue(undefined) }, "http://localhost:8080");
  await client.sessions.create(creation);
  await client.sessions.manageNative(native);
  expect(request.mock.calls).toEqual([
    ["http://localhost:8080/v1/sessions", { method: "POST", body: JSON.stringify(creation) }],
    ["http://localhost:8080/v1/sessions/empty%2Fdestination/native-management", { method: "POST", body: JSON.stringify({ command: native.command }) }],
  ]);
});

it("keeps JSON-RPC creation and native requests typed without starting a Turn", async () => {
  const transport = new RecordingTransport();
  const client = new AppServerClient(transport);
  await client.createSession(creation);
  await client.manageNativeSession(native);
  expect(transport.requests).toEqual([
    { method: "session/create", params: creation },
    { method: "session/manageNative", params: native },
  ]);
});
