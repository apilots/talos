// @vitest-environment jsdom
import { QueryClient } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";

import { getLlmConfig } from "@/features/settings/api";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { useLlmConfigQuery } from "./useLlmConfigQuery";

vi.mock("@/features/settings/api", () => ({ getLlmConfig: vi.fn().mockResolvedValue({}) }));

it("reads Talo configuration on open without waking again on focus or reconnect", async () => {
  const client = new QueryClient();
  const { result, unmount } = renderHook(() => useLlmConfigQuery("talo"), { wrapper: createQueryWrapper(client) });
  await waitFor(() => expect(result.current.isSuccess).toBe(true));
  client.getQueryCache().onFocus();
  client.getQueryCache().onOnline();
  expect(getLlmConfig).toHaveBeenCalledExactlyOnceWith("talo");
  unmount();
  client.clear();
});
