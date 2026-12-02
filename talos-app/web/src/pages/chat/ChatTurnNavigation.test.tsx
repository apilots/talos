// @vitest-environment jsdom

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import type { ChatRenderBlock } from "@/shared/types/ui";
import { ChatTurnNavigation } from "./ChatTurnNavigation";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function Transcript({ blocks }: { blocks: ChatRenderBlock[] }) {
  const viewportRef = useRef<HTMLDivElement>(null);
  return (
    <>
      <ChatTurnNavigation blocks={blocks} viewportRef={viewportRef} />
      <div ref={viewportRef}>
        {blocks.filter(block => block.kind === "user").map(block => (
          <div key={block.id} data-chat-user-block-id={block.id}>{block.text}</div>
        ))}
      </div>
    </>
  );
}

it("previews the selected Turn and clears the preview on a continuation marker", () => {
  const blocks: ChatRenderBlock[] = Array.from({ length: 26 }, (_, index) => ({
    kind: "user", id: `user-${index}`, text: `Question ${index}`, fileIds: [],
  }));
  render(<Transcript blocks={blocks} />);
  const marker = screen.getByRole("button", { name: "Go to turn: Question 25" });
  fireEvent.mouseEnter(marker);
  expect(screen.getByRole("tooltip").textContent).toContain("Question 25");

  fireEvent.mouseLeave(marker, { relatedTarget: screen.getByRole("button", { name: "Earlier turns" }) });
  expect(screen.queryByRole("tooltip")).toBeNull();
});

it("keeps the last Turn selected when its anchor cannot reach the viewport top", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: true }));
  const blocks: ChatRenderBlock[] = [
    { kind: "user", id: "first", text: "First", fileIds: [] },
    { kind: "user", id: "last", text: "Last", fileIds: [] },
  ];
  render(<Transcript blocks={blocks} />);
  const last = screen.getByText("Last");
  const viewport = last.parentElement!;
  Object.defineProperties(viewport, {
    scrollHeight: { value: 600 },
    clientHeight: { value: 500 },
    scrollTo: { value: vi.fn(() => {
      viewport.scrollTop = 100;
      fireEvent.scroll(viewport);
    }) },
  });
  const rect = last.getBoundingClientRect();
  vi.spyOn(last, "getBoundingClientRect").mockReturnValue({ ...rect, top: 130 });
  const marker = screen.getByRole("button", { name: "Go to turn: Last" });
  fireEvent.click(marker);

  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  expect(marker.getAttribute("aria-current")).toBe("location");
  expect(viewport.scrollTo).toHaveBeenCalledWith({ top: 106, behavior: "auto" });
});

it("follows transcript scrolling after a pointer-focused marker leaves the preview", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: true }));
  const blocks: ChatRenderBlock[] = Array.from({ length: 60 }, (_, index) => ({
    kind: "user", id: `user-${index}`, text: `Question ${index}`, fileIds: [],
  }));
  render(<Transcript blocks={blocks} />);
  const viewport = screen.getByText("Question 59").parentElement!;
  let visible = 0;
  Object.defineProperties(viewport, {
    scrollHeight: { value: 6000 },
    clientHeight: { value: 500 },
    scrollTo: { value: vi.fn() },
  });
  for (const anchor of Array.from(viewport.children)) {
    const index = Number((anchor as HTMLElement).dataset.chatUserBlockId?.split("-")[1]);
    vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => ({
      ...viewport.getBoundingClientRect(), top: (index - visible) * 100,
    }));
  }
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  const marker = screen.getByRole("button", { name: "Go to turn: Question 5" });
  fireEvent.pointerDown(marker);
  act(() => marker.focus());
  fireEvent.click(marker);
  fireEvent.mouseLeave(marker);
  visible = 45;
  viewport.scrollTop = 4500;
  fireEvent.wheel(viewport);
  fireEvent.scroll(viewport);
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });

  expect(screen.queryByRole("tooltip")).toBeNull();
  expect(screen.getByRole("button", { name: "Go to turn: Question 45" }).getAttribute("aria-current")).toBe("location");
});

it("keeps scroll observation stable while final-answer tokens update the preview", async () => {
  const initial: Extract<ChatRenderBlock, { kind: "user" }>[] = [
    { kind: "user", id: "first", text: "First", fileIds: [] },
    { kind: "user", id: "last", text: "Last", fileIds: [] },
  ];
  const { rerender } = render(<Transcript blocks={initial} />);
  const viewport = screen.getByText("Last").parentElement!;
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  const scan = vi.spyOn(viewport, "querySelectorAll");
  const attach = vi.spyOn(viewport, "addEventListener");
  for (const text of ["A", "An", "Answer"]) {
    rerender(<Transcript blocks={[...initial, {
      kind: "timeline", id: "output", items: [{
        kind: "assistant_text", itemId: "answer", phase: "final_answer",
        status: "running", text, startedAtMs: 0,
      }],
    }]} />);
  }
  fireEvent.mouseEnter(screen.getByRole("button", { name: "Go to turn: Last" }));
  expect(screen.getByRole("tooltip").textContent).toContain("Answer");
  expect(scan).not.toHaveBeenCalled();
  expect(attach.mock.calls.filter(([type]) => type === "scroll")).toHaveLength(0);

  rerender(<Transcript blocks={[...initial, { kind: "user", id: "new", text: "New", fileIds: [] }]} />);
  expect(scan).toHaveBeenCalledTimes(1);
});

it("selects the latest Turn while the active optimistic identity is being replaced", async () => {
  const initial: Extract<ChatRenderBlock, { kind: "user" }>[] = [
    { kind: "user", id: "first", text: "First", fileIds: [] },
    { kind: "user", id: "pending", text: "Pending", fileIds: [] },
  ];
  const { rerender } = render(<Transcript blocks={initial} />);
  const viewport = screen.getByText("Pending").parentElement!;
  Object.defineProperties(viewport, {
    scrollHeight: { value: 600 }, clientHeight: { value: 500 },
  });
  viewport.scrollTop = 100;
  fireEvent.scroll(viewport);
  await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  rerender(<Transcript blocks={[initial[0], { ...initial[1], turnId: "canonical" }]} />);
  expect(screen.getByRole("button", { name: "Go to turn: Pending" }).getAttribute("aria-current")).toBe("location");
});

it("retains keyboard focus and preview across intermediate smooth-scroll positions", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false }));
  const blocks: ChatRenderBlock[] = Array.from({ length: 80 }, (_, index) => ({
    kind: "user", id: `user-${index}`, text: `Question ${index}`, fileIds: [],
  }));
  render(<Transcript blocks={blocks} />);
  const viewport = screen.getByText("Question 79").parentElement!;
  let visible = 0;
  Object.defineProperties(viewport, {
    scrollHeight: { value: 8000 }, clientHeight: { value: 500 },
    scrollTo: { value: vi.fn() },
  });
  for (const anchor of Array.from(viewport.children)) {
    const index = Number((anchor as HTMLElement).dataset.chatUserBlockId?.split("-")[1]);
    vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => ({
      ...viewport.getBoundingClientRect(), top: (index - visible) * 100,
    }));
  }
  const frame = async () => {
    await act(async () => { await new Promise<void>(resolve => requestAnimationFrame(() => resolve())); });
  };
  await frame();
  const first = screen.getByRole("button", { name: "Go to turn: Question 0" });
  act(() => first.focus());
  fireEvent.keyDown(first, { key: "End" });
  await frame();
  const last = screen.getByRole("button", { name: "Go to turn: Question 79" });
  expect(document.activeElement).toBe(last);
  expect(viewport.scrollTo).toHaveBeenCalledWith({ top: 7876, behavior: "smooth" });

  for (const position of [10, 30, 50, 70]) {
    visible = position;
    viewport.scrollTop = position * 100;
    fireEvent.scroll(viewport);
    await frame();
    expect(document.activeElement).toBe(last);
    expect(screen.getByRole("tooltip").textContent).toContain("Question 79");
  }
  fireEvent.wheel(viewport);
  fireEvent.scroll(viewport);
  await frame();
  expect(screen.queryByRole("tooltip")).toBeNull();
  expect(screen.getByRole("button", { name: "Go to turn: Question 70" }).getAttribute("aria-current")).toBe("location");
});
