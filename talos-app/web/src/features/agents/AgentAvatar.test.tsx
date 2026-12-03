// @vitest-environment jsdom
import { createRef } from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AgentAvatar } from "./AgentAvatar";
import { defaultAgentAvatar } from "./avatar-options";

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it("follows the pointer across its containing row and resets when the row is left", () => {
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: false })));
  const interaction = createRef<HTMLButtonElement>();
  const { container } = render(<button ref={interaction}><AgentAvatar avatar={defaultAgentAvatar} interactionRef={interaction} /><span>Agent name</span></button>);
  const avatar = container.querySelector<HTMLElement>(".agent-avatar")!;
  vi.spyOn(interaction.current!, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 240, 64));
  vi.spyOn(avatar, "getBoundingClientRect").mockReturnValue(new DOMRect(12, 14, 36, 36));
  fireEvent(screen.getByText("Agent name"), new MouseEvent("pointermove", { bubbles: true, clientX: 100, clientY: 20 }));
  const gaze = avatar.style.getPropertyValue("--gaze-x");
  expect(gaze).not.toBe("");
  fireEvent(screen.getByText("Agent name"), new MouseEvent("pointermove", { bubbles: true, clientX: 220, clientY: 45 }));
  expect(avatar.style.getPropertyValue("--gaze-x")).not.toBe(gaze);
  fireEvent(interaction.current!, new MouseEvent("pointerleave"));
  expect(avatar.getAttribute("style")).toBeNull();
});
