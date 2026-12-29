import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";

const api = vi.hoisted(() => ({
  artifacts: vi.fn(),
  history: vi.fn(),
  gitCheckout: vi.fn(),
  events: vi.fn<(id: string, after: string | undefined, onEvent: unknown, signal: AbortSignal) => Promise<void>>(() => new Promise(() => undefined)),
  activeTurn: vi.fn(),
  sideChat: vi.fn(),
  subagents: vi.fn(),
}));

vi.mock("@/shared/api/client", async original => ({
  ...await original<typeof import("@/shared/api/client")>(),
  getTalosClient: () => ({
    fs: { gitCheckout: api.gitCheckout },
    capabilities: { read: () => ({ sessionArtifacts: true }) },
    artifacts: { list: api.artifacts },
    models: { list: () => Promise.resolve({ models: ["Main", "Alternate"].map(name => ({
      provider: "test", id: name, name,
      selection_capabilities: { reasoning: "effort", reasoning_efforts: ["medium", "high"], default_reasoning_effort: "medium" },
    })) }) },
    sessions: api,
    turns: { events: api.events },
  }),
}));

beforeEach(() => {
  api.events.mockClear();
  api.activeTurn.mockResolvedValue({ activeTurn: null, latestEventId: "ev_2", lastCompletedEventSeq: 2 });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(async () => { cleanup(); vi.unstubAllGlobals(); await i18n.changeLanguage("en"); });

export { api };
