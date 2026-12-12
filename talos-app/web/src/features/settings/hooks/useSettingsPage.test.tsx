// @vitest-environment jsdom

import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { installMemoryPersistence } from "@/shared/store/app-store.test-support";

import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { useSettingsPage } from "./useSettingsPage";

vi.mock("@/features/chat", () => ({
  useModelsQuery: () => ({
    data: {
      defaultModelSelection: {
        modelRef: { provider: "zhipu", id: "glm-5" },
        reasoningEffort: null,
      },
      models: [
        { id: "glm-5", name: "GLM-5", provider: "zhipu", context_window: 128000 },
        { id: "gpt-4.1", name: "GPT-4.1", provider: "openai", context_window: 128000 },
      ],
    },
  }),
}));

describe("useSettingsPage", () => {
  beforeEach(() => {
    installMemoryPersistence();
    useAppStore.setState((state) => ({
      ...state,
      connection: {
        ...state.connection,
        authToken: "",
        userId: "web-user",
      },
      locale: "en",
      uiTheme: "light",
    }));
  });

  it("tracks connection changes into the local draft", async () => {
    const { result, rerender } = renderHook(() => useSettingsPage());

    useAppStore.getState().setConnection({ userId: "alice" });
    rerender();

    await waitFor(() => {
      expect(result.current.draft.userId).toBe("alice");
    });
  });
});
