// @vitest-environment jsdom
import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { committedHistory, getComposerInput, renderControlledComposer, setComposerValue } from "./ChatComposer.test-utils";

afterEach(cleanup);

it.each(["Use Talos", "Send to provider", "Cancel"])("requires a native /swarm choice before dispatching %s", async choice => {
  const onSend = vi.fn();
  const onSwarm = vi.fn();
  renderControlledComposer({ nativeSlashPassthrough: true, onSend, onSwarm });
  setComposerValue("/swarm inspect");
  fireEvent.keyDown(getComposerInput(), { key: "Enter" });
  expect(onSend).not.toHaveBeenCalled();
  expect(onSwarm).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: choice }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(onSend).toHaveBeenCalledTimes(choice === "Send to provider" ? 1 : 0);
  expect(onSwarm).toHaveBeenCalledTimes(choice === "Use Talos" ? 1 : 0);
  if (choice === "Use Talos") expect(onSwarm).toHaveBeenCalledWith("inspect");
});

it.each(["$swarm inspect", "Try /swarm inspect", '"/swarm inspect"', "/swarming inspect"])("keeps %s literal", text => {
  const onSend = vi.fn();
  const onSwarm = vi.fn();
  renderControlledComposer({ onSend, onSwarm });
  setComposerValue(text);
  fireEvent.keyDown(getComposerInput(), { key: "Enter" });
  expect(onSend).toHaveBeenCalledOnce();
  expect(onSwarm).not.toHaveBeenCalled();
});

it("does not activate a command recalled from history", () => {
  const onSwarm = vi.fn();
  renderControlledComposer({ inputHistory: committedHistory("/swarm inspect"), onSwarm });
  fireEvent.keyDown(getComposerInput(), { key: "ArrowUp" });
  fireEvent.keyDown(getComposerInput(), { key: "Enter" });
  expect(onSwarm).not.toHaveBeenCalled();
});

it("preserves native dispatch when Swarm is unavailable", () => {
  const onSend = vi.fn();
  renderControlledComposer({ nativeSlashPassthrough: true, onSend });
  setComposerValue("/swarm");
  fireEvent.keyDown(getComposerInput(), { key: "Enter" });
  expect(onSend).toHaveBeenCalledOnce();
});
