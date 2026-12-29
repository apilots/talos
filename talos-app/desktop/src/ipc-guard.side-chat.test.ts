import { expect, it } from "vitest";
import { assertDesktopRendererInvoke } from "./ipc-guard";

it("accepts a boolean Side filter on the subagent list", () => {
  const list = (sides: unknown) => assertDesktopRendererInvoke("session/subagents", { sessionId: "main", sides });
  expect(() => list(true)).not.toThrow();
  expect(() => list("true")).toThrow();
});

it("only allows the idle startup action to deliver from the Side client", () => {
  const invoke = (action: unknown) => assertDesktopRendererInvoke("session/sideChat", { sessionId: "main", action });
  const ask = { type: "ask", sideId: null, clientRequestId: "question", input: { content: [{ type: "text" as const, text: "Progress?" }] } };
  expect(() => invoke(ask)).not.toThrow();
  expect(() => invoke({ ...ask, userPermissionMode: "fullAccess", input: { content: [{ type: "file", fileId: "img" }] } })).not.toThrow();
  expect(() => invoke({ ...ask, userPermissionMode: "admin" })).toThrow();
  const modelSelection = { modelRef: { provider: "test", id: "other" }, reasoningEffort: "high" };
  expect(() => invoke({ ...ask, modelSelection })).not.toThrow();
  expect(() => invoke({ ...ask, modelSelection: "other" })).toThrow();
  expect(() => invoke({ ...ask, sideId: "child", type: "startMain", modelSelection })).toThrow();
  expect(() => invoke({ clientRequestId: "start", text: "summary", sideId: "child", type: "startMain" })).not.toThrow();
  expect(() => invoke({ ...ask, sideId: "child", type: "share", parentTurnId: "active" })).toThrow();
  expect(() => invoke({ ...ask, type: "startMain" })).toThrow();
  expect(() => invoke({ ...ask, target: "parent" })).toThrow();
});
