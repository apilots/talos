// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";
import { i18n } from "@/shared/i18n/setup";
import { UserActionPanel } from "./UserActionPanel";

const action = (input: AppProtocol.SessionSendInput): AppProtocol.PendingUserAction => ({
  actionId: "send-approval", callId: "send-call", state: "pending",
  params: { type: "sandboxApproval", params: {
    toolName: "session", reason: "sessionCommunication",
    presentation: { type: "sessionSend", sessionId: "target-session-42", input },
    availableDecisions: ["allowOnce", "deny", "cancel"],
  } },
});

afterEach(cleanup);
beforeEach(async () => { await i18n.changeLanguage("en"); });

describe("Session send approval", () => {
  it("shows the exact target and text as data without changing the approval response", () => {
    const onSubmit = vi.fn();
    const text = "Review this change.\n<script>do not execute</script>";
    render(<UserActionPanel action={action({ type: "text", text })} onSubmit={onSubmit} />);
    expect(screen.getByText("Target Session")).toBeTruthy();
    expect(screen.getByText("target-session-42")).toBeTruthy();
    expect(screen.getByText(/Review this change/).textContent).toBe(text);
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.getByText(/does not change the sending Agent/)).toBeTruthy();
    for (const [label, response] of [["Allow once", "allowOnce"], ["Deny", "deny"], ["Cancel", "cancel"]]) {
      fireEvent.click(screen.getByRole("button", { name: label }));
      expect(onSubmit).toHaveBeenLastCalledWith({ type: "sandboxApproval", response });
    }
  });

  it("shows forward references separately from the target without inventing content or authors", () => {
    render(<UserActionPanel action={action({ type: "forward", turn: {
      sessionId: "original-source", turnId: "original-turn",
    }, messageId: "message-to-forward" })} onSubmit={vi.fn()} />);
    for (const fact of ["target-session-42", "original-source", "original-turn", "message-to-forward"]) {
      expect(screen.getByText(fact)).toBeTruthy();
    }
    expect(screen.getByText("Source Session")).toBeTruthy();
    expect(screen.getByText("Source Turn")).toBeTruthy();
    expect(screen.getByText("Message ID")).toBeTruthy();
    expect(screen.getByText(/message’s original author/)).toBeTruthy();
  });

  it("localizes the reason and facts and preserves disabled resolved decisions", async () => {
    await i18n.changeLanguage("zh-CN");
    const resolved = { ...action({ type: "text", text: "检查这条消息" }), state: "resolved" as const };
    const onSubmit = vi.fn();
    render(<UserActionPanel action={resolved} onSubmit={onSubmit} />);
    expect(screen.getByText("此 Agent 请求向另一个会话发送消息。")).toBeTruthy();
    expect(screen.getByText("目标会话")).toBeTruthy();
    expect(screen.getByText("审批仅允许本次发送，不会改变发送 Agent 或消息的原作者。")).toBeTruthy();
    const allow = screen.getByRole("button", { name: "仅允许一次" });
    expect((allow as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(allow);
    expect(onSubmit).not.toHaveBeenCalled();
  });
});
