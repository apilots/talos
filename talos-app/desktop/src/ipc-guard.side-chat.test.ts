import { expect, it } from "vitest";
import { assertDesktopRendererInvoke } from "./ipc-guard";

it("validates exact Side actions, including the confirmed parent state", () => {
  const invoke = (action: unknown) => assertDesktopRendererInvoke("session/sideChat", { sessionId: "main", action });
  const ask = { type: "ask", sideId: null, clientRequestId: "question", text: "Progress?" };
  expect(() => invoke(ask)).not.toThrow();
  expect(() => invoke({ type: "list", cursor: null })).not.toThrow();
  expect(() => invoke({ type: "stop", turn: { sessionId: "child", turnId: "turn" } })).not.toThrow();
  const share = { ...ask, type: "share", sideId: "child", parentTurnId: "active" };
  expect(() => invoke(share)).not.toThrow();
  expect(() => invoke({ ...share, parentTurnId: null })).toThrow();
  expect(() => invoke({ ...ask, sideId: "child", type: "startMain" })).not.toThrow();
  expect(() => invoke({ ...ask, type: "startMain" })).toThrow();
  expect(() => invoke({ ...share, target: "another-session" })).toThrow();
  expect(() => invoke({ ...ask, target: "parent" })).toThrow();
  expect(() => invoke({ type: "stop", turn: { sessionId: "child" } })).toThrow();
});
