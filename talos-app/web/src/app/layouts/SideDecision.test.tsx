// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { renderWithQueryClient as render } from "@/shared/test/query-wrapper";
import { useSideDecisionPanel } from "./SideDecision";

const api = vi.hoisted(() => ({
  sideChat: vi.fn(),
  activeTurn: vi.fn().mockResolvedValue({ activeTurn: null }),
}));
vi.mock("@/shared/api/client", async original => ({
  ...await original<typeof import("@/shared/api/client")>(),
  getTalosClient: () => ({ sessions: api }),
}));
afterEach(cleanup);

function SideDecision(props: Parameters<typeof useSideDecisionPanel>[0]) {
  return useSideDecisionPanel(props).panel;
}

it("shares only the edited decision after confirmation and preserves the turn and key on retry", async () => {
  api.activeTurn.mockResolvedValueOnce({ activeTurn: { identity: { turnId: "main-turn" }, state: "running" } });
  api.sideChat.mockReset().mockRejectedValueOnce(new Error("Lost reply"))
    .mockResolvedValue({ type: "shared", turn: { sessionId: "main", turnId: "main-turn" } });
  render(<SideDecision nodeId="local" sessionId="main" sideId="side" answer="Private notes" />);
  fireEvent.click(screen.getByRole("button", { name: "Share with main" }));
  const send = await screen.findByRole("button", { name: "Send to main" });
  const summary = screen.getByRole("textbox", { name: "Decision summary" });
  fireEvent.change(summary, { target: { value: "Use B" } });
  expect(api.sideChat).not.toHaveBeenCalled();
  fireEvent.click(send);
  expect(await screen.findByText(/Delivery unconfirmed/)).toBeVisible();
  expect(summary).toHaveValue("Use B");
  fireEvent.click(send);
  expect(await screen.findByText("Main session accepted the message.")).toBeVisible();
  expect(api.sideChat.mock.calls[0]).toEqual(api.sideChat.mock.calls[1]);
  expect(api.sideChat.mock.calls[0][0]).toMatchObject({ sessionId: "main", action: {
    type: "share", text: "Use B", sideId: "side", parentTurnId: "main-turn",
  } });
});

it("keeps a blocked summary and requires another click before starting an idle main session", async () => {
  api.activeTurn.mockResolvedValueOnce({ activeTurn: { state: "running", pendingInput: { type: "userAction" } } });
  api.sideChat.mockReset().mockResolvedValue({ type: "shared", turn: { sessionId: "main", turnId: "new" } });
  render(<SideDecision nodeId="local" sessionId="main" sideId="side" answer="Use A" />);
  fireEvent.click(screen.getByRole("button", { name: "Share with main" }));
  expect(await screen.findByText(/waiting for input or stopping/)).toBeVisible();
  expect(screen.queryByRole("button", { name: "Send to main" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Check again" }));
  const confirm = await screen.findByRole("button", { name: "Send to main" });
  expect(screen.getByText(/start a new reply/)).toBeVisible();
  expect(api.sideChat).not.toHaveBeenCalled();
  fireEvent.click(confirm);
  await screen.findByText("Main session accepted the message.");
  expect(api.sideChat.mock.calls[0][0]).toMatchObject({ action: { type: "startMain", text: "Use A", sideId: "side" } });
});
