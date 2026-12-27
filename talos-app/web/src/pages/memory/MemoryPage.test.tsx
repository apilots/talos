// @vitest-environment jsdom

import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { i18n } from "@/shared/i18n/setup";
import { renderWithQueryClient } from "@/shared/test/query-wrapper";
import { MemoryPage } from "./MemoryPage";

const api = {
  listEntries: vi.fn(), getEntry: vi.fn(), list: vi.fn(), get: vi.fn(), put: vi.fn(), search: vi.fn(),
};
const hit = {
  memoryId: "mem-1", title: "Architecture preference", preview: "Concise modules",
  kind: "preference", importance: "high", occurredAt: 1, rank: 1,
  source: { date: "2026-04-21", sessionId: "s", fromSeq: 1, untilSeq: 1 },
};
const other = { ...hit, memoryId: "mem-2", title: "Another entry", occurredAt: 2 };
const file = { date: "2026-04-21", content: "# Shared memory", version_token: "token-1", updated_at: 1776393847462 };

vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({ memory: api }) }));
vi.mock("@/features/connection", () => ({
  useConnectionSettings: () => ({ connection: { authStatus: "authenticated" } }),
}));
vi.mock("@/widgets/message-list/MarkdownRenderer", () => ({
  MarkdownRenderer: ({ text }: { text: string }) => <div>{text}</div>,
}));

function click(name: string | RegExp) {
  fireEvent.click(screen.getByRole("button", { name }));
}

describe("MemoryPage", () => {
  beforeEach(async () => {
    await i18n.changeLanguage("en");
    api.listEntries.mockResolvedValue({ data: [], nextCursor: null });
    api.getEntry.mockResolvedValue({ memory: { ...hit, body: "Complete body" } });
    api.get.mockResolvedValue({ file });
    api.list.mockResolvedValue({ data: [file] });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.clearAllMocks();
  });

  it("uses a bounded occurrence window and opens a source without preloading daily text", async () => {
    api.listEntries.mockResolvedValue({ data: [hit, other], nextCursor: null });
    renderWithQueryClient(<MemoryPage />);
    await screen.findByRole("heading", { name: hit.title });
    expect(api.list).not.toHaveBeenCalled();
    expect(api.get).not.toHaveBeenCalled();
    expect(api.getEntry).not.toHaveBeenCalled();
    expect(api.listEntries).toHaveBeenCalledWith(expect.objectContaining({ limit: 96 }), expect.anything());
    fireEvent.change(screen.getByLabelText("Time window"), { target: { value: "7" } });
    await waitFor(() => expect(api.listEntries).toHaveBeenCalledTimes(2));
    const { sinceAt, untilAt } = api.listEntries.mock.calls[1][0] as { sinceAt: number; untilAt: number };
    expect(untilAt - sinceAt + 1).toBe(7 * 86400);
    fireEvent.click(await screen.findByText(other.title, { selector: "button" }));
    expect(screen.getByRole("heading", { name: other.title })).toBeInTheDocument();
    click(/2026-04-21/);
    await screen.findByText(file.content);
    expect(api.get).toHaveBeenCalledWith({ date: hit.source.date });
  });

  it("filters before the graph limit and identifies a truncated result", async () => {
    api.listEntries.mockResolvedValueOnce({ data: [other], nextCursor: "more" })
      .mockResolvedValue({ data: [{ ...hit, kind: "decision" }], nextCursor: null });
    renderWithQueryClient(<MemoryPage />);
    await screen.findByText("Latest 1");
    click("Decision");
    await screen.findByRole("heading", { name: hit.title });
    expect(api.listEntries).toHaveBeenLastCalledWith(
      expect.objectContaining({ kinds: ["decision"], limit: 96 }), expect.anything(),
    );
  });

  it("pages active hits, filters on the server and loads details on expansion", async () => {
    api.listEntries.mockImplementation(({ cursor }: { cursor?: string }) => Promise.resolve(
      cursor ? { data: [other], nextCursor: null } : { data: [hit], nextCursor: "next" },
    ));
    renderWithQueryClient(<MemoryPage />);
    click("active");
    fireEvent.click(await screen.findByText("Load more"));
    await screen.findByText(other.title);
    expect(api.listEntries).toHaveBeenCalledWith(expect.objectContaining({ cursor: "next" }), expect.anything());
    fireEvent.click(screen.getByText("Filter"));
    fireEvent.change(screen.getByLabelText("Importance"), { target: { value: "high" } });
    expect(api.listEntries).toHaveBeenCalledWith(expect.objectContaining({ importance: "high" }), expect.anything());
    expect(api.getEntry).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByText(hit.title));
    await screen.findByText("Complete body");
    expect(api.getEntry).toHaveBeenCalledWith({ memoryId: hit.memoryId });
    click("Star map");
    await screen.findByRole("heading", { name: hit.title });
    expect(api.listEntries).toHaveBeenLastCalledWith(expect.objectContaining({ untilAt: hit.occurredAt }), expect.anything());
    click("Now");
    await screen.findByRole("heading", { name: hit.title });
    click("active");
    fireEvent.click(await screen.findByText(hit.title));
    fireEvent.click(await screen.findByRole("button", { name: /Open daily memory/ }));
    await screen.findByText(file.content);
    expect(api.get).toHaveBeenCalledWith({ date: hit.source.date });
  });

  it("clears the selected graph anchor when a new search starts", async () => {
    api.listEntries.mockImplementation(({ query }) => Promise.resolve({
      data: [query === "Another" ? other : hit], nextCursor: null,
    }));
    renderWithQueryClient(<MemoryPage />);
    click("active");
    fireEvent.click(await screen.findByText(hit.title));
    fireEvent.click(await screen.findByRole("button", { name: "Star map" }));
    await screen.findByRole("heading", { name: hit.title });
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "Another" } });
    await screen.findByRole("heading", { name: other.title });
  });

  it("retains a complete document draft across tabs and cancelled date switches", async () => {
    await i18n.changeLanguage("zh-CN");
    renderWithQueryClient(<MemoryPage />);
    click("daily");
    fireEvent.click(await screen.findByRole("button", { name: "编辑" }));
    expect(screen.getByText(/请编辑完整的每日记忆文档/)).toBeInTheDocument();
    fireEvent.change(screen.getByDisplayValue(file.content), { target: { value: "Draft" } });
    click("overview");
    click("daily");
    const discard = vi.spyOn(window, "confirm").mockReturnValue(false);
    click(/2026-04-21/);
    expect(discard).toHaveBeenCalled();
    expect(screen.getByDisplayValue("Draft")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "保存" })).toBeEnabled();
  });

  it("renders explicit offline errors with retry instead of empty memory", async () => {
    api.list.mockRejectedValue(new Error("Computer is offline."));
    api.get.mockRejectedValue(new Error("Failed to load daily memory."));
    renderWithQueryClient(<MemoryPage />);
    click("daily");
    await waitFor(() => expect(screen.getAllByRole("alert")).toHaveLength(2));
    expect(screen.getByText("Computer is offline.")).toBeInTheDocument();
    expect(screen.getByText("Failed to load daily memory.")).toBeInTheDocument();
    expect(screen.queryByText(i18n.t("memory:noMemoryDetail"))).not.toBeInTheDocument();
    expect(screen.queryByText(i18n.t("memory:newFileTitle"))).not.toBeInTheDocument();
    for (const button of screen.getAllByRole("button", { name: i18n.t("common:retryNow") })) fireEvent.click(button);
    expect(api.list).toHaveBeenCalledTimes(2);
    expect(api.get).toHaveBeenCalledTimes(2);
  });

  it("renders a genuine empty state", async () => {
    api.list.mockResolvedValue({ data: [] });
    api.get.mockResolvedValue({ file: { ...file, content: "", version_token: "" } });
    renderWithQueryClient(<MemoryPage />);
    click("daily");
    await screen.findByText(i18n.t("memory:noMemoryDetail"));
    expect(screen.getByText(i18n.t("memory:newFileTitle"))).toBeInTheDocument();
    expect(screen.getByText(i18n.t("memory:emptyPreview"))).toBeInTheDocument();
  });
});
