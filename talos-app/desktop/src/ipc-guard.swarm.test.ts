import { expect, it } from "vitest";

import { assertDesktopRendererInvoke, isDesktopRendererMethod } from "./ipc-guard";

it.each(["swarm/get", "swarm/board/list", "swarm/decide"])(
  "keeps %s unavailable until the renderer supports Swarm owner controls",
  (method) => {
    expect(isDesktopRendererMethod(method)).toBe(false);
    expect(() => assertDesktopRendererInvoke(method, {})).toThrow("not allowed");
  },
);
