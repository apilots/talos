// @vitest-environment jsdom
import { QueryClient } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";

import { getLlmConfig } from "@/features/settings/api";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { useLlmConfigQuery } from "./useLlmConfigQuery";

vi.mock("@/features/settings/api", () => ({ getLlmConfig: vi.fn().mockResolvedValue({}) }));

it("reads LLM configuration for the current environment", async () => {
  const client = new QueryClient();
  const { result, unmount } = renderHook(() => useLlmConfigQuery(), { wrapper: createQueryWrapper(client) });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  expect(getLlmConfig).toHaveBeenCalledExactlyOnceWith();
  unmount();
  client.clear();
});
