import { afterEach, expect, it, vi } from "vitest";
import { dialog, shell } from "electron";
import { DesktopAppServerController } from "./app-server-controller";
import { FakeBridge } from "./app-server-controller.test-support";
import { showVersionBlock } from "./desktop-version-block";

vi.mock("electron", () => ({
  BaseWindow: { getFocusedWindow: () => null },
  app: { getLocale: () => "zh-CN" },
  dialog: { showMessageBox: vi.fn() },
  shell: { openExternal: vi.fn() },
}));
afterEach(() => { vi.restoreAllMocks(); vi.clearAllMocks(); });

it.each(["REQUIRED", "BUSY"])("stops recovery and shows the %s prompt once, even across stderr chunks", async reason => {
  const onVersionBlock = vi.fn();
  const onRuntimeState = vi.fn();
  const bridge = new FakeBridge();
  const factory = vi.fn(() => bridge);
  vi.spyOn(console, "error").mockImplementation(() => undefined);
  const controller = new DesktopAppServerController({ bridgeFactory: factory, onVersionBlock, onRuntimeState });
  await controller.connect();
  bridge.emitStderr("TALOS_DESKTOP_" + reason + "_VERSION=0.1.");
  expect(onVersionBlock).not.toHaveBeenCalled();
  bridge.emitExit(78);
  bridge.emitStderr("21-1\n");
  bridge.emitStderr("TALOS_DESKTOP_BUSY_VERSION=0.1.20\n");
  expect(onVersionBlock).toHaveBeenCalledExactlyOnceWith({ reason, version: "0.1.21-1" });
  expect(onRuntimeState).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "error" }));
  await expect(controller.connect()).rejects.toThrow("compatible version");
  expect(factory).toHaveBeenCalledOnce();
  await controller.close();
});

it("offers a version-specific release only after the user selects downloads", async () => {
  const box = vi.mocked(dialog.showMessageBox);
  box.mockResolvedValueOnce({ response: 1, checkboxChecked: false }).mockResolvedValue({ response: 0, checkboxChecked: false });
  await showVersionBlock({ reason: "REQUIRED", version: "0.1.21-1" });
  await showVersionBlock({ reason: "BUSY", version: "0.1.21" });
  expect(shell.openExternal).not.toHaveBeenCalled();
  await showVersionBlock({ reason: "REQUIRED", version: "0.1.21-1" });
  expect(shell.openExternal).toHaveBeenCalledExactlyOnceWith("https://github.com/apilots/talos/releases/tag/v0.1.21-1");
});

it.each([
  ["", { reason: "UNKNOWN" }],
  ["TALOS_DESKTOP_REQUIRED_VERSION=0.2.0-rc.1+test", { reason: "REQUIRED", version: "0.2.0-rc.1+test" }],
])("handles a startup block before initialize completes (%s)", async (stderr, expected) => {
  const bridge = new FakeBridge();
  const notify = vi.fn();
  const factory = vi.fn(() => bridge);
  vi.spyOn(console, "error").mockImplementation(() => undefined);
  vi.spyOn(bridge, "connect").mockImplementation(() => {
    bridge.emitStderr(stderr);
    bridge.emitExit(78);
    return Promise.reject(new Error("startup failed"));
  });
  const controller = new DesktopAppServerController({ desktopHost: true, bridgeFactory: factory, onVersionBlock: notify });
  await expect(controller.connect()).rejects.toThrow("startup failed");
  expect(factory).toHaveBeenCalledWith(expect.objectContaining({ args: ["--desktop-host"] }));
  await vi.waitFor(() => expect(notify).toHaveBeenCalledExactlyOnceWith(expected));
  await expect(controller.connect()).rejects.toThrow("compatible version");
  await controller.close();
});
