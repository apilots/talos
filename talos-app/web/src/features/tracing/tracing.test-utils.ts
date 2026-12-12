import { cleanup } from "@testing-library/react";
import { afterEach, vi } from "vitest";
import type { TalosWebClient } from "@/shared/api/client";

type Trajectory = TalosWebClient["trajectory"];
const trajectory = vi.hoisted(() => ({
  capabilities: vi.fn<Trajectory["capabilities"]>(),
  readTurn: vi.fn<Trajectory["readTurn"]>(),
  readRequest: vi.fn<Trajectory["readRequest"]>(),
  readTool: vi.fn<Trajectory["readTool"]>(),
  payload: vi.fn<Trajectory["payload"]>(),
}));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({ trajectory }) }));
export { trajectory };

const originalScroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");

export function installTracingDom({ narrow = true } = {}) {
  Element.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: narrow }));
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
}

afterEach(() => {
  cleanup();
  if (originalScroll) Object.defineProperty(Element.prototype, "scrollIntoView", originalScroll);
  else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  vi.unstubAllGlobals();
  for (const method of Object.values(trajectory)) method.mockReset();
});
