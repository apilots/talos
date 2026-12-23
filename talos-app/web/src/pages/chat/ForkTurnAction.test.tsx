// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, useLocation } from "react-router-dom";
import { afterEach, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { getTalosClient } from "@/shared/api/client";
import { ForkTurnAction } from "./ForkTurnAction";

const { fork, generateSessionId } = vi.hoisted(() => ({ fork: vi.fn(), generateSessionId: vi.fn() }));
vi.mock("@/shared/api/client", () => ({
  getTalosClient: vi.fn(() => Promise.resolve({ sessions: { fork } })),
}));
vi.mock("@/features/chat", () => ({ generateSessionId }));

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

function Location() {
  const { pathname, search } = useLocation();
  return <output>{pathname}{search}</output>;
}

it("branches at the selected Turn and opens the returned Session on its Computer", async () => {
  generateSessionId.mockReturnValue("fork-request");
  fork.mockResolvedValue({ id: "child", nodeId: "computer" });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <ForkTurnAction sessionId="parent" turnId="turn-two" computerId="computer" />
        <Location />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  fireEvent.keyDown(screen.getByRole("button", { name: "More response actions" }), { key: "Enter" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Branch in new chat" }));
  await waitFor(() => expect(screen.getByText("/sessions/child?computerId=computer")).toBeTruthy());
  expect(getTalosClient).toHaveBeenCalledWith({ sessionId: "parent", nodeId: "computer" });
  expect(fork).toHaveBeenCalledOnce();
  expect(fork).toHaveBeenCalledWith({ sessionId: "parent", atTurnId: "turn-two", requestId: "fork-request" });
});

it("retains the request ID for a failed Fork and uses a new ID after success", async () => {
  generateSessionId.mockReturnValueOnce("retry-id").mockReturnValueOnce("next-id");
  fork.mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValueOnce({ id: "first-child" })
    .mockResolvedValueOnce({ id: "second-child" });
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <ForkTurnAction sessionId="parent" turnId="turn-two" />
        <Location />
      </MemoryRouter>
    </QueryClientProvider>,
  );

  async function branch() {
    fireEvent.keyDown(screen.getByRole("button", { name: "More response actions" }), { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Branch in new chat" }));
  }

  await branch();
  await screen.findByRole("alert");
  await branch();
  await screen.findByText("/sessions/first-child");
  await branch();
  await screen.findByText("/sessions/second-child");

  expect(fork.mock.calls).toEqual([
    [expect.objectContaining({ requestId: "retry-id" })],
    [expect.objectContaining({ requestId: "retry-id" })],
    [expect.objectContaining({ requestId: "next-id" })],
  ]);
});
