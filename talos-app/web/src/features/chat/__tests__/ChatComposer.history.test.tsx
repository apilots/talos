// @vitest-environment jsdom

import "@testing-library/jest-dom/vitest";

import { cleanup, fireEvent } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { buildSessionInputHistory } from "../session-input-history";
import { buildBlocksFromHistorySnapshot } from "../stream-events";
import { historyTextItem, sessionHistory } from "./streaming-fixtures";
import {
  committedHistory,
  getComposerInput,
  getComposerValue,
  moveCursorToEnd,
  renderComposer,
  renderControlledComposer,
  renderControlledComposerWithRebuiltHistory,
  setComposerSelection,
  setComposerValue,
} from "./ChatComposer.test-utils";

describe("ChatComposer input history", () => {
  beforeEach(() => {
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((callback) => {
      callback(0);
      return 0;
    });
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it("keeps subagent reports visible but skips them on ArrowUp", () => {
    const history = sessionHistory([
      historyTextItem("original", "user_input", "input", "My request"),
      historyTextItem("progress", "user_input", "input", "Child progress"),
    ]);
    history.data[0].result.result.messages[1].messageId = "msg_subagent_report_123";
    const built = buildBlocksFromHistorySnapshot(history);
    const original = [expect.objectContaining({ text: "My request" })];
    const inputHistory = buildSessionInputHistory(history, undefined);
    expect(inputHistory.committed).toEqual(original);
    expect(built.inputItems).toEqual(original);
    expect(JSON.stringify(built.blocks)).toContain("Child progress");
    renderControlledComposer({ inputHistory });
    fireEvent.keyDown(getComposerInput(), { key: "ArrowUp" });
    expect(getComposerValue()).toBe("My request");
  });

  it("navigates session input history from an empty composer with ArrowUp", () => {
    renderControlledComposer({ inputHistory: committedHistory("first input", "second input") });
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("second input");

    setComposerSelection(0, textarea);
    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("first input");

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("first input");
  });

  it("keeps history navigation when parent rerenders with the same history identity", () => {
    renderControlledComposerWithRebuiltHistory(["older input", "latest input"]);
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("latest input");

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("older input");
  });

  it("restores the original draft after navigating past the newest history item", () => {
    renderControlledComposer({
      initialDraft: "current draft",
      inputHistory: committedHistory("older input", "latest input"),
    });
    const textarea = getComposerInput();
    moveCursorToEnd(textarea);

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("latest input");

    fireEvent.keyDown(textarea, { key: "ArrowDown" });
    expect(getComposerValue(textarea)).toBe("current draft");
  });

  it("does not start history navigation with ArrowDown", () => {
    renderControlledComposer({ inputHistory: committedHistory("latest input") });
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "ArrowDown" });

    expect(getComposerValue(textarea)).toBe("");
  });

  it("does not add pending input to keyboard history once committed history owns its message", () => {
    renderControlledComposer({
      inputHistory: {
        committed: [
          { messageId: "msg-1", itemIndex: 0, text: "older input", fileIds: [] },
          { messageId: "msg-2", itemIndex: 0, text: "latest input", fileIds: [] },
        ],
        pendingInput: {
          text: "latest input",
          fileIds: [],
          clientMessageId: "client-1",
          serverMessageId: "msg-2",
          phase: "completed",
        },
      },
    });
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("latest input");

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("older input");
  });

  it("does not add completed pending input to keyboard history before canonical history catches up", () => {
    renderControlledComposer({
      inputHistory: {
        committed: [
          { messageId: "msg-1", itemIndex: 0, text: "older input", fileIds: [] },
          {
            messageId: "msg-2",
            itemIndex: 0,
            text: "latest committed input",
            fileIds: [],
          },
        ],
        pendingInput: {
          text: "completed pending input",
          fileIds: [],
          clientMessageId: "client-1",
          serverMessageId: "msg-pending",
          phase: "completed",
        },
      },
    });
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("latest committed input");

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("older input");
  });

  it("keeps native textarea navigation when the cursor is not at the end", () => {
    renderControlledComposer({
      initialDraft: "first line\nsecond line",
      inputHistory: committedHistory("latest input"),
    });
    const textarea = getComposerInput();
    setComposerSelection(0, textarea);

    fireEvent.keyDown(textarea, { key: "ArrowUp" });

    expect(getComposerValue(textarea)).toBe("first line\nsecond line");
  });

  it("resets history navigation after manual edits", () => {
    renderControlledComposer({ inputHistory: committedHistory("older input", "latest input") });
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("latest input");

    setComposerValue("manual edit", textarea);
    moveCursorToEnd(textarea);
    fireEvent.keyDown(textarea, { key: "ArrowDown" });

    expect(getComposerValue(textarea)).toBe("manual edit");
  });

  it("does not navigate history during IME composition or modifier key shortcuts", () => {
    renderControlledComposer({ inputHistory: committedHistory("latest input") });
    const textarea = getComposerInput();
    const composingEvent = new KeyboardEvent("keydown", { bubbles: true, key: "ArrowUp" });
    Object.defineProperty(composingEvent, "isComposing", { value: true });

    fireEvent(textarea, composingEvent);
    expect(getComposerValue(textarea)).toBe("");

    fireEvent.keyDown(textarea, { ctrlKey: true, key: "ArrowUp" });
    expect(getComposerValue(textarea)).toBe("");
  });

  it("allows Enter to queue another message while streaming", () => {
    const onSend = vi.fn();
    renderControlledComposer({
      initialDraft: "send this",
      inputHistory: committedHistory("latest input"),
      onSend,
    });
    const textarea = getComposerInput();

    fireEvent.keyDown(textarea, { key: "Enter" });

    expect(onSend).toHaveBeenCalledTimes(1);

    cleanup();
    renderComposer({ draft: "send this later", isStreaming: true, onSend });
    fireEvent.keyDown(getComposerInput(), { key: "Enter" });
    expect(onSend).toHaveBeenCalledTimes(2);
  });
});
