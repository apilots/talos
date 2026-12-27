import { expect, it } from "vitest";

import { assertDesktopRendererInvoke } from "./ipc-guard";

const session = { sessionId: "source" };
const task = { ...session, taskId: "task" };
const decision = {
  taskId: "task",
  action: "confirm",
  expectedRevision: { objectiveRevision: 1, planRevision: 2 },
  clientRequestId: "confirm-once",
};

it.each([
  ["swarm/list", session],
  ["swarm/start", { ...session, objective: "Review", clientRequestId: "start-once" }],
  ["swarm/get", task],
  ["swarm/board/list", { ...task, page: {} }],
  ["swarm/decide", { ...session, decision }],
] as const)("accepts scoped %s requests", (method, params) => {
  expect(() => assertDesktopRendererInvoke(method, params)).not.toThrow();
  expect(() => assertDesktopRendererInvoke(method, {})).toThrow();
});

it("requires a reviewed revision and keeps role-only calls private", () => {
  expect(() => assertDesktopRendererInvoke("swarm/decide", {
    ...session, decision: { ...decision, expectedRevision: {} },
  })).toThrow();
  expect(() => assertDesktopRendererInvoke("swarm/board/post", task)).toThrow();
});
