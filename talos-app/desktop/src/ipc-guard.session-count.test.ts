import { expect, it } from "vitest";

import { assertDesktopRendererInvoke } from "./ipc-guard";

it("accepts only an empty object for the current account's session count", () => {
  expect(() => assertDesktopRendererInvoke("session/count", {})).not.toThrow();
  for (const params of [null, [], { userId: "other" }, { sessionId: "s" }]) {
    expect(() => assertDesktopRendererInvoke("session/count", params)).toThrow("Invalid desktop renderer params");
  }
});
