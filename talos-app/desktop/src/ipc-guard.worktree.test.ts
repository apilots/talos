import { expect, it } from "vitest";
import { assertDesktopRendererInvoke } from "./ipc-guard";

it("limits worktree recovery to session-scoped operations and requires a target only for rebind", () => {
  const invoke = (params: unknown) => assertDesktopRendererInvoke("git/worktree/manage", params);
  const sessionId = "session-1";
  for (const action of ["status", "list", "unbind"]) {
    expect(() => invoke({ action, sessionId })).not.toThrow();
    expect(() => invoke({ action, sessionId, checkout: undefined })).not.toThrow();
    expect(() => invoke({ action, sessionId, checkout: "/other" })).toThrow();
    expect(() => invoke({ action, sessionId, checkout: null })).toThrow();
    expect(() => invoke({ action, sessionId, directory: undefined })).toThrow();
  }
  expect(() => invoke({ action: "rebind", sessionId, checkout: "/new" })).not.toThrow();
  expect(() => invoke({ action: "rebind", sessionId })).toThrow();
  for (const checkout of [undefined, null, "   ", 42]) {
    expect(() => invoke({ action: "rebind", sessionId, checkout })).toThrow();
  }
  expect(() => invoke({ action: "rebind", sessionId, checkout: "/new", force: true })).toThrow();
  expect(() => invoke({ action: "status", sessionId: "  " })).toThrow();
  expect(() => invoke({ action: "list", directory: "/repo" })).toThrow();
  expect(() => invoke({ action: "remove", sessionId })).toThrow();
});

it("allows browser, git, worktree config and Computer-level worktree inventory RPCs", () => {
  for (const path of ["browser", "git", "worktree"] as const) {
    expect(() => assertDesktopRendererInvoke("config/get", { path, nodeId: "computer-1" })).not.toThrow();
    expect(() => assertDesktopRendererInvoke("config/update", {
      value: { type: path, value: {} }, nodeId: "computer-1",
    })).not.toThrow();
  }
  expect(() => assertDesktopRendererInvoke("git/worktree/inventory/list", { nodeId: "computer-1" })).not.toThrow();
  expect(() => assertDesktopRendererInvoke("git/worktree/inventory/remove", {
    nodeId: "computer-1", checkout: "/tmp/wt/demo",
  })).not.toThrow();
  expect(() => assertDesktopRendererInvoke("git/worktree/inventory/remove", { checkout: "" })).toThrow();
});
