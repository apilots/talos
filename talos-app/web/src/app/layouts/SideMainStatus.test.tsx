// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-browser";
import { pendingUserAction } from "@/features/chat/__tests__/streaming-fixtures";
import { useAppStore } from "@/shared/store/app-store";
import { SideMainStatus } from "./SideMainStatus";

afterEach(cleanup);
beforeEach(() => useAppStore.setState({ streams: {}, mainConversationRequest: null }));

it("shows pending actions, clears them after handling, and returns to the main conversation", () => {
  const store = useAppStore.getState();
  render(<SideMainStatus sessionId="main" />);
  expect(screen.queryByRole("button")).toBeNull();
  const approval = { type: "sandboxApproval", params: {} } as AppProtocol.PendingUserAction["params"];
  act(() => store.setPendingUserAction("main", pendingUserAction({ params: approval })));
  fireEvent.click(screen.getByRole("button", { name: "Main chat needs approval" }));
  expect(useAppStore.getState().mainConversationRequest).toEqual({ sessionId: "main" });
  act(() => store.setPendingUserAction("main", pendingUserAction()));
  expect(screen.getByRole("button", { name: "Main chat needs a reply" })).toBeVisible();
  act(() => store.setPendingUserAction("main", undefined));
  expect(screen.queryByRole("button")).toBeNull();
});

it("ignores existing outcomes and clears a new outcome when another turn starts", () => {
  const store = useAppStore.getState();
  const old = { status: "completed" as const, occurredAt: 1, turnId: "old", eventSeq: 1 };
  store.setStreamMeta("main", { lastOutcome: old });
  render(<SideMainStatus sessionId="main" />);
  expect(screen.queryByRole("button")).toBeNull();
  const failed = { status: "failed" as const, occurredAt: 1, turnId: "new", eventSeq: 2 };
  act(() => store.setStreamMeta("main", { lastOutcome: failed }));
  expect(screen.getByRole("button", { name: "Main chat failed" })).toBeVisible();
  act(() => store.setStreamMeta("main", { lastOutcome: { ...failed } }));
  expect(screen.getByRole("button", { name: "Main chat failed" })).toBeVisible();
  act(() => store.setStreamMeta("main", { isStreaming: true, activeTurnId: "next" }));
  expect(screen.queryByRole("button")).toBeNull();
  act(() => store.setStreamMeta("main", { isStreaming: false, lastOutcome: { status: "stopped", occurredAt: 1, turnId: "next", eventSeq: 3 } }));
  expect(screen.getByRole("button", { name: "Main chat stopped" })).toBeVisible();
});
