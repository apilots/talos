// @vitest-environment jsdom

import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { useActiveEntries } from "./useActiveEntries";
import { getTodayDateString, useMemoryPage } from "./useMemoryPage";

const listMemoryFiles = vi.fn();
const getMemoryFile = vi.fn();
const searchMemory = vi.fn();
const getMemoryEntry = vi.fn();
const putMemoryFile = vi.fn();

vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({
    memory: {
      list: listMemoryFiles,
      get: getMemoryFile,
      search: searchMemory,
      getEntry: getMemoryEntry,
      put: putMemoryFile,
    },
  }),
}));

vi.mock("@/features/chat", () => ({
  useConnectionKey: () => "test-connection",
}));

describe("useMemoryPage helpers", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.useRealTimers();

    const today = getTodayDateString();

    listMemoryFiles.mockResolvedValue({
      data: [
        {
          date: today,
          section_count: 1,
          updated_at: 1776393847462,
          version_token: "token-1",
        },
      ],
    });

    getMemoryFile.mockResolvedValue({
      file: {
        date: today,
        section_count: 1,
        content: "# Existing memory",
        updated_at: 1776393847462,
        version_token: "token-1",
      },
    });

    searchMemory.mockResolvedValue({
      data: [
        {
          memoryId: "mem-1",
          title: "Talos architecture",
          preview: "Talos architecture memory result",
          kind: "fact",
          importance: "normal",
          occurredAt: 1,
          rank: 1,
          source: {
            date: today,
            sessionId: null,
            fromSeq: null,
            untilSeq: null,
          },
        },
      ],
    });

    getMemoryEntry.mockResolvedValue({
      memory: {
        memoryId: "mem-1",
        title: "Talos architecture",
        body: "Complete Talos architecture memory.",
        kind: "fact",
        importance: "normal",
        occurredAt: 1,
        source: {
          date: today,
          sessionId: null,
          fromSeq: null,
          untilSeq: null,
        },
      },
    });

    putMemoryFile.mockResolvedValue({
      file: {
        date: today,
        section_count: 1,
        content: "# Updated memory",
        updated_at: 1776393847462,
        version_token: "token-2",
      },
    });
  });

  it("uses the browser-local calendar day", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 6, 21, 0, 30));

    expect(getTodayDateString()).toBe("2026-07-21");
  });

  it("calls memory search and derives dates from search results", async () => {
    const { result } = renderHook(() => useMemoryPage(), {
      wrapper: createQueryWrapper(),
    });

    await waitFor(() => {
      expect(result.current.files).toHaveLength(1);
      expect(result.current.selectedDetail.version_token).toBe("token-1");
    });

    act(() => {
      result.current.setQuery("Talos");
    });

    expect(searchMemory).not.toHaveBeenCalled();

    await act(async () => {
      await new Promise((resolve) => window.setTimeout(resolve, 500));
    });

    await waitFor(() => {
      expect(searchMemory).toHaveBeenCalledWith(
        { query: "Talos", limit: 20 },
        expect.objectContaining({ signal: expect.any(AbortSignal) as unknown }),
      );
    });

    await waitFor(() => {
      expect(result.current.searchResults).toHaveLength(1);
      expect(result.current.searchResultDates).toEqual([getTodayDateString()]);
    });
  });

  it("saves the current memory file with version matching", async () => {
    const { result } = renderHook(() => useMemoryPage(), {
      wrapper: createQueryWrapper(),
    });

    await waitFor(() => {
      expect(result.current.selectedDetail.version_token).toBe("token-1");
    });

    act(() => {
      result.current.setEditorContent("# Updated memory");
    });

    await act(async () => {
      await result.current.saveCurrent();
    });

    expect(putMemoryFile).toHaveBeenCalledWith({
      date: getTodayDateString(),
      content: "# Updated memory",
      expected_version: "token-1",
    });
  });

  it("keeps the draft and reports a rejected document save without an unhandled rejection", async () => {
    putMemoryFile.mockRejectedValueOnce(new Error("Dream Memory generated metadata is required"));
    const { result } = renderHook(() => useMemoryPage(), {
      wrapper: createQueryWrapper(),
    });
    await waitFor(() => expect(result.current.selectedDetail.version_token).toBe("token-1"));
    const draft = "# Neon memory test\n\nComputer verification note";
    act(() => result.current.setEditorContent(draft));

    await act(async () => {
      await expect(result.current.saveCurrent()).resolves.toBeUndefined();
    });

    await waitFor(() => expect(result.current.saveError).toBe("Dream Memory generated metadata is required"));
    expect(result.current.editorContent).toBe(draft);
    expect(result.current.selectedDetail.content).toBe("# Existing memory");
    expect(result.current.isDirty).toBe(true);
    expect(result.current.isSaving).toBe(false);
  });

  it("loads a search result by memory id before opening its daily file", async () => {
    const { result } = renderHook(() => useMemoryPage(), {
      wrapper: createQueryWrapper(),
    });

    act(() => {
      result.current.selectMemory("mem-1");
    });

    await waitFor(() => {
      expect(getMemoryEntry).toHaveBeenCalledWith({ memoryId: "mem-1" });
      expect(result.current.selectedMemory?.body).toBe("Complete Talos architecture memory.");
    });

    act(() => {
      result.current.selectDate(getTodayDateString());
    });

    expect(result.current.selectedMemory).toBeNull();
  });

  it("surfaces list and detail offline errors with retry instead of masking them as empty", async () => {
    const offlineError = new TalosApiError({
      code: AppProtocol.ErrorCode.ServiceUnavailable,
      message: "Selected Computer is offline.",
      localization: null,
    });
    listMemoryFiles.mockRejectedValueOnce(offlineError);
    getMemoryFile.mockRejectedValueOnce(offlineError);

    const { result } = renderHook(() => useMemoryPage(), {
      wrapper: createQueryWrapper(),
    });

    await waitFor(() => {
      expect(result.current.listError).toBe("Selected Computer is offline.");
      expect(result.current.detailError).toBe("Selected Computer is offline.");
    });

    await act(async () => {
      await result.current.saveCurrent();
    });
    expect(putMemoryFile).not.toHaveBeenCalled();

    await act(async () => {
      await result.current.retryList();
      await result.current.retryDetail();
    });

    await waitFor(() => {
      expect(result.current.listError).toBeNull();
      expect(result.current.detailError).toBeNull();
      expect(result.current.files).toHaveLength(1);
      expect(result.current.selectedDetail.version_token).toBe("token-1");
    });
  });

  it("keeps empty state error-free when the server genuinely returns no files and ResourceNotFound", async () => {
    listMemoryFiles.mockResolvedValueOnce({ data: [] });
    getMemoryFile.mockRejectedValueOnce(
      new TalosApiError({
        code: AppProtocol.ErrorCode.ResourceNotFound,
        message: "Not found",
        localization: null,
      }),
    );

    const { result } = renderHook(() => useMemoryPage(), {
      wrapper: createQueryWrapper(),
    });

    await waitFor(() => {
      expect(result.current.isLoadingList).toBe(false);
      expect(result.current.isLoadingDetail).toBe(false);
    });

    expect(result.current.listError).toBeNull();
    expect(result.current.detailError).toBeNull();
    expect(result.current.files).toEqual([]);
    expect(result.current.selectedDetail.version_token).toBe("");
    expect(result.current.selectedDetail.content).toBe("");
  });
});

it("removes cached hits at their expiry even without a refetch", () => {
  vi.useFakeTimers();
  try {
    vi.setSystemTime(1000);
    const items = [1, 2, 3, undefined].map((expiresAt) => ({
      memoryId: String(expiresAt), kind: "fact" as const, importance: "normal" as const,
      preview: "", title: "", occurredAt: 1, rank: 0,
      source: { date: "1970-01-01", sessionId: null, fromSeq: null, untilSeq: null, expiresAt },
    }));
    const { result, unmount } = renderHook(() => useActiveEntries(items));
    expect(result.current).toEqual(items.slice(1));
    act(() => { vi.advanceTimersByTime(1000); });
    expect(result.current).toEqual(items.slice(2));
    act(() => { vi.advanceTimersByTime(1000); });
    expect(result.current).toEqual(items.slice(3));
    unmount();
  } finally {
    vi.useRealTimers();
  }
});
