import { describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";

import { assertDesktopRendererInvoke } from "./ipc-guard";

describe("native Session desktop IPC envelopes", () => {
  const requests = [
    {
      method: "session/create",
      params: {
        sessionId: "empty-session", nodeId: null, modelSelection: null,
        userPermissionMode: null, projectId: null, currentDirectory: null,
      },
    },
    {
      method: "session/manageNative",
      params: {
        sessionId: "empty-session",
        command: {
          type: "fork",
          target: { type: "listEntry", sessionId: "native-source", pageCursor: "", archived: "only" },
          cursorId: "announced-cursor",
          configOptions: [{ configId: "enabled", value: { type: "boolean", value: false } }],
        },
      },
    },
    { method: "session/activity", params: { sessionId: "native-session" } },
    {
      method: "session/cancelActivity",
      params: {
        sessionId: "native-session", generation: 0,
        target: { type: "toolCall", toolCallId: "tool-1", scope: { type: "root" } },
      },
    },
    {
      method: "session/respondActivity",
      params: {
        sessionId: "native-session", generation: 12, actionId: "permission-1",
        response: { type: "externalPermission", response: { type: "selectedOption", optionId: "allow" } },
      },
    },
  ] satisfies AppProtocol.ClientRequestParams[];

  it.each(requests)("admits typed $method requests", ({ method, params }) => {
    expect(() => assertDesktopRendererInvoke(method, params)).not.toThrow();
  });

});
