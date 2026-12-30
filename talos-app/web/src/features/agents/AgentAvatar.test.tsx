// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { applyStreamEvent } from "../chat/stream-events";
import { pendingUserAction, turnCompleted } from "../chat/__tests__/streaming-fixtures";
import { AgentAvatarEditor } from "./AgentAvatarEditor";
import * as animation from "./avatar-motion";
import { defaultAgentAvatar } from "./avatar-options";
import { AgentSidebarRow } from "./AgentSidebarRow";
import { avatarStatus, memberActivity } from "./agent-status";
import type { AppProtocol } from "@talos/sdk-core";

const { pose, transition } = animation;
const agent: AppProtocol.AgentSummary = { activity: null, conversationSessionId: "session-1", agentRef: { nodeId: "computer-1", agentId: "agent-1" }, name: "Agent name", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true };

afterEach(() => {
  cleanup();
  useAppStore.setState({ streams: {} });
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("follows the pointer across its containing row and resets when the row is left", () => {
  const media = { matches: false };
  vi.stubGlobal("matchMedia", () => media);
  const timedAgent = { ...agent, activity: { lastActivityAt: 1_700_000_000 } };
  const { container } = render(<AgentSidebarRow agent={timedAgent} active={false} onSelect={vi.fn()} />);
  const interaction = screen.getByRole("button");
  const avatar = container.querySelector<HTMLElement>(".agent-avatar")!;
  vi.spyOn(interaction, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 240, 64));
  vi.spyOn(avatar, "getBoundingClientRect").mockReturnValue(new DOMRect(12, 14, 36, 36));
  fireEvent(screen.getByText("Agent name"), new MouseEvent("pointermove", { bubbles: true, clientX: 100, clientY: 20 }));
  const gaze = avatar.style.getPropertyValue("--gaze-x");
  expect(gaze).not.toBe("");
  fireEvent(screen.getByRole("time"), new MouseEvent("pointermove", { bubbles: true, clientX: 220, clientY: 45 }));
  expect(avatar.style.getPropertyValue("--gaze-x")).not.toBe(gaze);
  fireEvent(interaction, new MouseEvent("pointerleave"));
  expect(avatar.getAttribute("style")).toBeNull();
  media.matches = true;
  fireEvent(interaction, new MouseEvent("pointermove", { bubbles: true, clientX: 100, clientY: 20 }));
  expect(avatar.getAttribute("style")).toBeNull();
});

it("layers hover and click reactions over the live sidebar state without swallowing selection", () => {
  vi.useFakeTimers();
  vi.stubGlobal("Path2D", class {});
  vi.stubGlobal("DOMMatrix", class {});
  const media = { matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() };
  vi.stubGlobal("matchMedia", () => media);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({} as CanvasRenderingContext2D);
  let current!: animation.Motion;
  let frame!: animation.Motion;
  vi.spyOn(animation, "paintAvatar").mockImplementation((_canvas, _appearance, motion) => {
    current = motion;
    frame = { ...motion };
  });
  const select = vi.fn();
  const row = (selectedStatus: Parameters<typeof AgentSidebarRow>[0]["selectedStatus"]) =>
    <AgentSidebarRow agent={agent} active onSelect={select} selectedStatus={selectedStatus} />;
  const { container, rerender } = render(row("idle"));
  const canvas = container.querySelector("canvas")!;
  const click = () => {
    fireEvent.click(canvas);
    vi.advanceTimersByTime(80);
    return frame;
  };
  fireEvent.pointerEnter(canvas);
  vi.advanceTimersByTime(300);
  fireEvent.pointerLeave(canvas);
  vi.advanceTimersByTime(500);
  expect(frame.reaction).toBeUndefined();
  fireEvent.pointerEnter(canvas);
  vi.advanceTimersByTime(750);
  expect(frame.reaction?.action).toBe("tilt");
  expect(["wink", "nod", "laugh"]).toContain(click().reaction?.action);
  expect(select).toHaveBeenCalledWith(agent.agentRef);
  expect(["shake", "hop", "startle"]).toContain(click().reaction?.action);
  for (const [state, action] of [["thinking", "glance"], ["working", "nod"], ["failed", "shake"]] as const) {
    rerender(row(state));
    const base = frame;
    expect(base.reaction).toBeUndefined();
    vi.advanceTimersByTime(1200);
    const reacted = click();
    expect(reacted).toMatchObject({ state, since: base.since, reaction: { action } });
    const time = performance.now() / 1000;
    expect(pose(reacted, time + 0.32)).not.toEqual(pose(base, time + 0.32));
    expect(pose(reacted, time + 1.5)).toEqual(pose(base, time + 1.5));
  }
  rerender(row("completed"));
  expect(click().action).toBe("hop");
  expect(frame.reaction).toBeUndefined();
  media.matches = true;
  rerender(row("idle"));
  // Reduced motion paints only once. Inspect the live object after the click.
  expect(current.still).toBe(true);
  fireEvent.click(canvas);
  expect(current.reaction).toBeUndefined();
  vi.advanceTimersByTime(50);
});

it("renders accessible thinking, working, and waiting avatar status from live stream state", () => {
  render(<AgentSidebarRow agent={agent} active={false} onSelect={vi.fn()} />);
  expect(screen.queryByRole("status")).toBeNull();
  function update(stream: ReturnType<typeof useAppStore.getState>["streams"][string]) {
    act(() => { useAppStore.setState({ streams: { "session-1": stream } }); });
  }
  update({ isStreaming: true, connectionState: "reconnecting", blocks: [] });
  expect(screen.getByRole("status", { name: "Retrying" })).toBeTruthy();
  update({ isStreaming: true, connectionState: "awaiting", blocks: [] });
  expect(screen.getByRole("status", { name: "Thinking" }).getAttribute("data-status")).toBe("thinking");
  update({
    isStreaming: true,
    blocks: [{
      id: "t1", kind: "timeline", live: true,
      items: [{ itemId: "tool-1", kind: "tool_call", phase: "acting", status: "running", callId: "c1", toolName: "Read", arguments: {}, progress: [], startedAtMs: 10 }],
    }],
  });
  expect(screen.getByRole("status", { name: "Working" }).getAttribute("data-status")).toBe("working");
  update({ isStreaming: true, blocks: [], pendingUserAction: pendingUserAction() });
  expect(screen.getByRole("status", { name: "Waiting for your reply" }).getAttribute("data-status")).toBe("waiting");
  update({ isStreaming: true, blocks: [], pendingUserAction: pendingUserAction({ state: "resuming" }) });
  expect(screen.getByRole("status", { name: "Thinking" })).toBeTruthy();
});

it("prioritizes delegated requests for input over running and queued siblings", () => {
  const queued = { id: "1", agentId: "maker", requestId: "a", queued: true };
  const running = { ...queued, id: "2", queued: false };
  const waiting = { ...running, id: "3", waitingSessionIds: ["work"] };
  expect(memberActivity([queued]).get("maker")).toBe("queued");
  expect(memberActivity([running, queued]).get("maker")).toBe("working");
  expect(memberActivity([waiting, running, queued]).get("maker")).toBe("waiting");
  expect(avatarStatus(agent, "working", true, "queued")).toBe("working");
  expect(avatarStatus(agent, "thinking", true, "completed")).toBe("thinking");
  expect(avatarStatus(agent, "idle", true, "completed")).toBe("completed");
  expect(avatarStatus(agent, "working", false, "waiting")).toBe("offline");
});

it("shows a fresh terminal result once, expires it and never celebrates restored history", () => {
  vi.useFakeTimers();
  const row = <AgentSidebarRow agent={{ ...agent, conversationSessionId: "sess-1" }} active onSelect={vi.fn()} />;
  const view = render(row);
  const terminal = turnCompleted(1);
  terminal.event.data.occurredAt = Math.floor(Date.now() / 1000);
  act(() => { applyStreamEvent("sess-1", terminal); });
  expect(screen.getByRole("status", { name: "Completed" })).toBeTruthy();
  act(() => { vi.advanceTimersByTime(3000); });
  expect(screen.queryByRole("status")).toBeNull();
  view.unmount();
  const restored = render(row);
  expect(screen.queryByRole("status")).toBeNull();
  act(() => { applyStreamEvent("sess-1", terminal); });
  expect(screen.queryByRole("status")).toBeNull();
  const failed = turnCompleted(2);
  failed.event.data.occurredAt = Math.floor(Date.now() / 1000);
  failed.event.data.payload = { type: "turnFailed", data: {
    error: { code: "internalError", message: "Failed", localization: null }, retryable: false,
  } };
  act(() => { applyStreamEvent("sess-1", failed); });
  expect(screen.getByRole("status", { name: "Failed" })).toBeTruthy();
  restored.rerender(<AgentSidebarRow agent={agent} active onSelect={vi.fn()} />);
  restored.rerender(row);
  expect(screen.queryByRole("status")).toBeNull();
});

it("previews all eleven states on a shape and saves only its appearance", () => {
  const onSave = vi.fn();
  const appearance = { type: "preset", shape: "ghost", color: "lilac", material: "sticker" } as const;
  const { baseElement } = render(<AgentAvatarEditor value={appearance} onSave={onSave} onClose={vi.fn()} />);
  const featured = screen.getByRole("group", { name: "Featured avatars" });
  expect(within(featured).getAllByRole("button").map(button => button.getAttribute("aria-label")))
    .toEqual(["cloud preset", "ghost preset", "screen preset", "octo preset", "star preset"]);
  fireEvent.click(screen.getByRole("button", { name: "Preview", expanded: false }));
  expect(within(screen.getByRole("group", { name: "Shape" })).getAllByRole("button")).toHaveLength(20);
  expect(screen.getByRole("button", { name: "Sticker", pressed: true })).toBeTruthy();
  expect(screen.getByRole("button", { name: "lilac", pressed: true })).toBeTruthy();
  for (const [name, state] of [
    ["Thinking", "thinking"], ["Working", "working"], ["Waiting", "waiting"], ["Success", "completed"],
    ["Failed", "failed"], ["Retrying", "retrying"], ["Queued", "queued"], ["Teamwork", "collaborating"],
    ["Paused", "paused"], ["Offline", "offline"], ["Idle", null],
  ] as const) {
    fireEvent.click(screen.getByRole("button", { name }));
    expect(baseElement.querySelector('[data-shape="ghost"]')?.getAttribute("data-status")).toBe(state);
  }
  fireEvent.click(screen.getByRole("button", { name: "Expressions" }));
  fireEvent.click(screen.getByRole("button", { name: "Smiling" }));
  fireEvent.click(screen.getByRole("button", { name: "Actions" }));
  fireEvent.click(screen.getByRole("button", { name: "Hop" }));
  expect(onSave).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(onSave).toHaveBeenCalledWith(appearance);
  fireEvent.click(screen.getByRole("button", { name: "star preset" }));
  fireEvent.click(screen.getByRole("button", { name: "Hide preview", expanded: true }));
  expect(screen.queryByRole("button", { name: "Actions" })).toBeNull();
  expect(screen.getByRole("button", { name: "star preset", pressed: true })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Jelly", pressed: true })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(onSave).toHaveBeenLastCalledWith({ type: "preset", shape: "star", color: "sand", material: "jelly" });
});

it("restores legacy flat presets, edits material and shape together and keeps character selection separate", () => {
  const onSave = vi.fn();
  const editor = (value: AppProtocol.AgentAvatar) => <AgentAvatarEditor value={value} onSave={onSave} onClose={vi.fn()} />;
  const view = render(editor(defaultAgentAvatar));
  expect(screen.getByRole("button", {name: "Flat", pressed:true})).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Octopus" }));
  fireEvent.click(screen.getByRole("button", { name: "Plush" }));
  fireEvent.click(screen.getByRole("button", { name: "orange" }));
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  const saved = { type: "preset", shape: "octo", color: "orange", material: "plush" } as const;
  expect(onSave).toHaveBeenCalledWith(saved);
  view.unmount();
  render(editor(saved));
  expect(screen.getByRole("button", { name: "Plush", pressed:true })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Cat ears" })).toBeNull();
  fireEvent.keyDown(screen.getByRole("tab", { name: "Shape" }), { key: "ArrowRight" });
  expect(screen.getByRole("tab", { name: "Character", selected: true })).toBeTruthy();
  expect(screen.queryByRole("group", { name: "Featured avatars" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Plush" })).toBeNull();
  expect(screen.queryByRole("button", { name: /Talos/ })).toBeNull();
  const characters = within(screen.getByRole("tabpanel", { name: "Character" })).getAllByRole("button");
  expect(characters.map(button => button.querySelector("[data-shape]")?.getAttribute("data-shape"))).toEqual([
    "talosCat", "talosClassic", "forestCourier", "skyPilot", "lightKeeper", "potSprout",
    "luckyCat", "trailTanuki", "lionDance", "redPanda",
  ]);
  fireEvent.click(screen.getByRole("button", { name: "Red panda" }));
  expect(screen.queryByRole("button", { name: "Offline" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Preview", expanded: false }));
  fireEvent.click(screen.getByRole("button", { name: "Offline" }));
  expect(document.querySelectorAll('[data-shape][data-status="offline"]')).toHaveLength(11);
  fireEvent.click(screen.getByRole("button", { name: "Waiting" }));
  expect(document.querySelectorAll('[data-shape][data-status="waiting"]')).toHaveLength(11);
  expect(screen.queryByRole("status")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(onSave).toHaveBeenLastCalledWith({ type: "preset", shape: "redPanda", color: "ink" });
  fireEvent.click(screen.getByRole("tab", { name: "Shape" }));
  expect(screen.getByRole("button", { name: "Preview", expanded: false })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Actions" })).toBeNull();
  expect(screen.getByRole("button", { name: "Plush", pressed: true })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(onSave).toHaveBeenLastCalledWith(saved);
  cleanup();
  render(editor({ type: "preset", shape: "skyPilot", color: "ink" }));
  expect(screen.getByRole("tab", { name: "Character", selected: true })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Pilot", pressed: true })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Idle" })).toBeNull();
});

it("animates the character in the same canvas as other presets without a visible status badge", () => {
  const character = { ...agent, metadata: {
    agentRef: agent.agentRef, modelSelection: null, metadataRevision: 1, createdAt: 1, updatedAt: 1,
    avatar: { ...defaultAgentAvatar, shape: "talosCat" as const },
  } };
  const { container } = render(<AgentSidebarRow agent={character} active onSelect={vi.fn()} />);
  const avatar = container.querySelector('[data-shape="talosCat"]')!;
  expect(avatar.querySelector("canvas")).toBeTruthy();
  expect(avatar.querySelector("img")).toBeNull();
  act(() => { useAppStore.setState({ streams: { "session-1": { isStreaming: true, blocks: [] } } }); });
  expect(avatar.getAttribute("data-status")).toBe("thinking");
  expect(screen.getByRole("status", { name: "Thinking" }).classList.contains("sr-only")).toBe(true);
});

it("keeps both eyes visible through the success hop, blink cycle and reduced motion", () => {
  for (const still of [false, true]) {
    const success = transition("completed", 0, 0, still);
    for (const time of [0, 0.4, 0.95, 1.92, 2.5]) {
      const frame = pose(success, time);
      expect(frame.blink).toBe(0);
      expect(frame.expression.features.slice(0, 2).every(open => open > 0.8)).toBe(true);
      expect(frame.expression.eyes.every(([, height]) => height > 0)).toBe(true);
    }
  }
});

it("breathes, blinks and looks around without pointer input unless motion is reduced", () => {
  const idle = transition("idle", 0, 0, false);
  const frames = Array.from({ length: 160 }, (_, i) => pose(idle, i / 20));
  expect(frames.some(frame => frame.y > 6)).toBe(true);
  expect(frames.some(frame => frame.y < -6)).toBe(true);
  expect(frames.some(frame => frame.blink > 0.8)).toBe(true);
  expect(frames.some(frame => frame.dx > 10)).toBe(true);
  const still = transition("idle", 0, 0, true);
  expect(pose(still, 7)).toEqual(pose(still, 0));
});
