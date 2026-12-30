import { expect, it } from "vitest";
import { assertDesktopRendererInvoke } from "./ipc-guard";

it("accepts a boolean Side filter on the subagent list", () => {
  const list = (sides: unknown) => assertDesktopRendererInvoke("session/subagents", { sessionId: "main", sides });
  expect(() => list(true)).not.toThrow();
  expect(() => list("true")).toThrow();
});

it("accepts Side input and settings without a delivery target", () => {
  const invoke = (params: object) => assertDesktopRendererInvoke("session/sideChat", { sessionId: "main", ...params });
  const ask = { sideId: null, clientRequestId: "question", input: { content: [{ type: "text" as const, text: "Progress?" }] } };
  expect(() => invoke(ask)).not.toThrow();
  expect(() => invoke({ ...ask, userPermissionMode: "fullAccess", input: { content: [{ type: "file", fileId: "img" }] } })).not.toThrow();
  expect(() => invoke({ ...ask, userPermissionMode: "admin" })).toThrow();
  const modelSelection = { modelRef: { provider: "test", id: "other" }, reasoningEffort: "high" };
  expect(() => invoke({ ...ask, modelSelection })).not.toThrow();
  expect(() => invoke({ ...ask, modelSelection: "other" })).toThrow();
  expect(() => invoke({ ...ask, sideId: "" })).toThrow();
  expect(() => invoke({ ...ask, target: "parent" })).toThrow();
});
