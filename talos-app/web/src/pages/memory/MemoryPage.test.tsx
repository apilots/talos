// @vitest-environment jsdom

import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { i18n } from "@/shared/i18n/setup";
import { MemoryPage } from "./MemoryPage";

const useMemoryPageMock = vi.fn<typeof buildMemoryState>();
const useConnectionSettingsMock = vi.fn<() => { connection: import("@/features/connection/store").ConnectionState }>();

vi.mock("@/features/memory", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/features/memory")>();
  return {
    ...actual,
    formatMemoryDate: () => "Apr 21, 2026",
    useMemoryPage: () => useMemoryPageMock(),
  };
});

vi.mock("@/features/connection", () => ({
  useConnectionSettings: () => useConnectionSettingsMock(),
}));

vi.mock("@/widgets/message-list/MarkdownRenderer", () => ({
  MarkdownRenderer: ({ text }: { text: string }) => <div data-testid="markdown-preview">{text}</div>,
}));

function buildMemoryState(): ReturnType<typeof import("@/features/memory").useMemoryPage> {
  return {
    query: "",
    setQuery: vi.fn(),
    files: [
      {
        date: "2026-04-21", section_count: 1, updated_at: 1776393847462, version_token: "token-1",
      },
    ],
    searchResults: [],
    searchResultDates: [],
    selectedMemory: null,
    selectedDate: "2026-04-21",
    selectedDetail: {
      date: "2026-04-21",
      section_count: 1,
      content: "# Shared memory",
      version_token: "token-1",
      updated_at: 1776393847462,
    },
    editorContent: "# Shared memory",
    setEditorContent: vi.fn(),
    selectDate: vi.fn(),
    selectMemory: vi.fn(),
    openToday: vi.fn(),
    retryList: vi.fn(),
    retryDetail: vi.fn(),
    retrySearch: vi.fn(),
    saveCurrent: vi.fn(),
    isDirty: false,
    isLoadingList: false,
    isFetchingList: false,
    isLoadingDetail: false,
    isFetchingDetail: false,
    isLoadingMemory: false,
    isSearching: false,
    isSearchPending: false,
    isSaving: false,
    listError: null,
    detailError: null,
    searchError: null,
    memoryError: null,
    saveError: null,
  };
}

describe("MemoryPage", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("allows authenticated users to switch into edit mode", async () => {
    await i18n.changeLanguage("zh-CN");
    useConnectionSettingsMock.mockReturnValue({
      connection: {
        authStatus: "authenticated",
        authRole: "user",
        accountType: "Free",
        authToken: "",
        authUsername: "user",
        userId: "user",
      },
    });
    useMemoryPageMock.mockReturnValue(buildMemoryState());

    render(<MemoryPage />);

    fireEvent.click(screen.getByRole("button", { name: "编辑" }));

    expect(screen.getByRole("button", { name: "保存" })).toBeInTheDocument();
    expect(screen.getByDisplayValue("# Shared memory")).toBeInTheDocument();
    expect(screen.getByText(/请编辑完整的每日记忆文档/)).toBeInTheDocument();
  });

  it("loads a search hit by id and opens its source file explicitly", async () => {
    await i18n.changeLanguage("en");
    useConnectionSettingsMock.mockReturnValue({
      connection: { authStatus: "authenticated", authRole: "user", authToken: "", accountType: "Free", authUsername: "user", userId: "user" },
    });
    const state: ReturnType<typeof buildMemoryState> = {
      ...buildMemoryState(),
      query: "architecture",
      searchResults: [
        {
          memoryId: "mem-1",
          title: "Architecture preference",
          preview: "Concise modules",
          kind: "preference",
          importance: "high",
          occurredAt: 1,
          rank: 1,
          source: { date: "2026-04-21", sessionId: null, fromSeq: 1, untilSeq: 1 },
        },
      ],
      searchResultDates: ["2026-04-21"],
    };
    useMemoryPageMock.mockReturnValue(state);
    const view = render(<MemoryPage />);

    fireEvent.click(screen.getByRole("button", { name: /Architecture preference/ }));
    expect(state.selectMemory).toHaveBeenCalledWith("mem-1");

    useMemoryPageMock.mockReturnValue({
      ...state,
      selectedMemory: {
        memoryId: "mem-1",
        title: "Architecture preference",
        body: "Complete memory body",
        kind: "preference",
        importance: "high",
        occurredAt: 1,
        source: { date: "2026-04-21", sessionId: null, fromSeq: 1, untilSeq: 1 },
      },
    });
    view.rerender(<MemoryPage />);
    fireEvent.click(screen.getByRole("button", { name: "Open daily memory" }));

    expect(state.selectDate).toHaveBeenCalledWith("2026-04-21");
  });

  it("renders explicit offline/fetch errors with retry and never fabricates empty memory state", async () => {
    await i18n.changeLanguage("en");
    useConnectionSettingsMock.mockReturnValue({
      connection: { authStatus: "authenticated", authRole: "user", authToken: "", accountType: "Free", authUsername: "user", userId: "user" },
    });
    const retryList = vi.fn();
    const retryDetail = vi.fn();
    useMemoryPageMock.mockReturnValue({
      ...buildMemoryState(),
      files: [],
      selectedDetail: {
        date: "2026-04-21",
        section_count: 0,
        content: "",
        version_token: "",
        updated_at: null,
      },
      editorContent: "",
      listError: "Computer is offline.",
      detailError: "Failed to load daily memory.",
      retryList,
      retryDetail,
    });

    render(<MemoryPage />);

    const alerts = screen.getAllByRole("alert");
    expect(alerts).toHaveLength(2);
    expect(screen.getByText("Computer is offline.")).toBeInTheDocument();
    expect(screen.getByText("Failed to load daily memory.")).toBeInTheDocument();

    expect(screen.queryByText(i18n.t("memory:noMemoryDetail"))).not.toBeInTheDocument();
    expect(screen.queryByText(i18n.t("memory:newFileTitle"))).not.toBeInTheDocument();
    expect(screen.queryByText(i18n.t("memory:newFileDetail"))).not.toBeInTheDocument();
    expect(screen.queryByText(i18n.t("memory:emptyPreview"))).not.toBeInTheDocument();

    const retryButtons = screen.getAllByRole("button", { name: i18n.t("common:retryNow") });
    expect(retryButtons).toHaveLength(2);
    fireEvent.click(retryButtons[0]);
    fireEvent.click(retryButtons[1]);
    expect(retryList).toHaveBeenCalledOnce();
    expect(retryDetail).toHaveBeenCalledOnce();
  });

  it("renders normal empty memory state when the server genuinely returns no files", async () => {
    await i18n.changeLanguage("en");
    useConnectionSettingsMock.mockReturnValue({
      connection: { authStatus: "authenticated", authRole: "user", authToken: "", accountType: "Free", authUsername: "user", userId: "user" },
    });
    useMemoryPageMock.mockReturnValue({
      ...buildMemoryState(),
      files: [],
      selectedDetail: {
        date: "2026-04-21",
        section_count: 0,
        content: "",
        version_token: "",
        updated_at: null,
      },
      editorContent: "",
    });

    render(<MemoryPage />);

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByText(i18n.t("memory:noMemoryDetail"))).toBeInTheDocument();
    expect(screen.getByText(i18n.t("memory:newFileTitle"))).toBeInTheDocument();
    expect(screen.getByText(i18n.t("memory:emptyPreview"))).toBeInTheDocument();
  });
});
