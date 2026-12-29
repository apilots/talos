import { expect, it } from "vitest";
import { assertDesktopRendererInvoke } from "./ipc-guard";

it("only allows the idle startup action to deliver from the Side client", () => {
  const invoke = (action: unknown) => assertDesktopRendererInvoke("session/sideChat", { sessionId: "main", action });
  const ask = { type: "ask", sideId: null, clientRequestId: "question", text: "Progress?" };
  expect(() => invoke(ask)).not.toThrow();
  expect(() => invoke({ type: "list", cursor: null })).not.toThrow();
  expect(() => invoke({ type: "stop", turn: { sessionId: "child", turnId: "turn" } })).not.toThrow();
  expect(() => invoke({ ...ask, sideId: "child", type: "startMain" })).not.toThrow();
  expect(() => invoke({ ...ask, sideId: "child", type: "share", parentTurnId: "active" })).toThrow();
  expect(() => invoke({ ...ask, type: "startMain" })).toThrow();
  expect(() => invoke({ ...ask, target: "parent" })).toThrow();
  expect(() => invoke({ type: "stop", turn: { sessionId: "child" } })).toThrow();
});
