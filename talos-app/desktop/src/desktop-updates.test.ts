import { rm, rmdir, rename, chmod } from "node:fs/promises";
import { execFile } from "node:child_process";
import { imageTarget, replaceImage } from "./app-image-update";
import { afterEach, expect, it, vi } from "vitest";
import { app, dialog, shell } from "electron";
import { DesktopUpdates, isUpdatePage } from "./desktop-updates";
import { checkRelease, downloadRelease } from "./desktop-release";

vi.mock("electron", () => ({
  BaseWindow: { getFocusedWindow: () => null },
  app: { isPackaged: true, getAppPath: () => "/product", getVersion: () => "0.1.21", getPath: () => "/downloads", relaunch: vi.fn(), quit: vi.fn() },
  dialog: { showMessageBox: vi.fn() },
  shell: { openPath: vi.fn(), showItemInFolder: vi.fn() },
}));
vi.mock("./desktop-release", () => ({ checkRelease: vi.fn(), downloadRelease: vi.fn() }));
vi.mock("node:fs/promises", () => ({ mkdtemp: () => "/downloads/private", rename: vi.fn(), rm: vi.fn(() => Promise.resolve()), rmdir: vi.fn(), chmod: vi.fn() }));

const release = { version: "0.1.21-1", name: "test", size: 32, sha256: "a".repeat(64) };
afterEach(() => { vi.resetAllMocks(); vi.unstubAllGlobals(); });

it("limits updates to the packaged product page", () => {
  expect(isUpdatePage("file:///product/web/dist/index.html#/settings")).toBe(true);
  expect(isUpdatePage("https://example.org/")).toBe(false);
  expect(isUpdatePage("file:///product/web/dist/other.html")).toBe(false);
});

it("shares concurrent checks, waits for native confirmation and drops stale candidates on failure", async () => {
  const updates = new DesktopUpdates(vi.fn());
  vi.mocked(checkRelease).mockResolvedValueOnce(release).mockRejectedValueOnce(new Error("offline"));
  vi.mocked(dialog.showMessageBox).mockResolvedValue({ response: 1, checkboxChecked: false });
  const [result] = await Promise.all([updates.check(), updates.check()]);
  expect(checkRelease).toHaveBeenCalledOnce();
  expect(result).toEqual({ version: release.version, progress: null });
  expect(dialog.showMessageBox).not.toHaveBeenCalled();
  await Promise.all([updates.install(true), updates.install(true)]);
  await expect(updates.check()).rejects.toThrow("offline");
  await updates.install(true);
  expect(dialog.showMessageBox).toHaveBeenCalledOnce();
  expect(downloadRelease).not.toHaveBeenCalled();
});

it("resets progress after a failed download without opening or executing anything", async () => {
  const publish = vi.fn();
  const updates = new DesktopUpdates(publish);
  vi.mocked(checkRelease).mockResolvedValue(release);
  vi.mocked(dialog.showMessageBox).mockResolvedValue({ response: 0, checkboxChecked: false });
  vi.mocked(downloadRelease).mockRejectedValue(new Error("invalid hash"));
  await updates.check();
  await expect(updates.install(false)).rejects.toThrow("invalid hash");
  expect(publish).toHaveBeenCalledWith({ version: release.version, progress: 0 });
  expect(publish).toHaveBeenLastCalledWith({ version: release.version, progress: null });
  expect(shell.openPath).not.toHaveBeenCalled();
  expect(shell.showItemInFolder).not.toHaveBeenCalled();
  expect(app.relaunch).not.toHaveBeenCalled();
});

vi.mock("./app-image-update", () => ({ imageTarget: vi.fn(), replaceImage: vi.fn() }));
vi.mock("node:child_process", () => ({
  execFile: vi.fn((_file: string, _args: string[], done: (err: null) => void) => done(null)),
}));

function setup(platform: string) {
  const env = { ...process.env, APPIMAGE: "/private/Talos.AppImage", APPDIR: "/mount" };
  vi.stubGlobal("process", Object.create(process, {
    platform: { value: platform }, env: { value: env }, execPath: { value: "/mount/talos" },
  }));
  vi.mocked(checkRelease).mockResolvedValue(release);
  vi.mocked(dialog.showMessageBox).mockResolvedValue({ response: 0, checkboxChecked: false });
  return new DesktopUpdates(vi.fn());
}

it("waits for a pending check and opens the quarantined macOS image", async () => {
  const updates = setup("darwin");
  await Promise.all([updates.check(), updates.install(true)]);
  expect(execFile).toHaveBeenCalledWith("/usr/bin/xattr", expect.arrayContaining(["com.apple.quarantine"]), expect.any(Function));
  expect(rename).toHaveBeenCalledBefore(vi.mocked(shell.openPath));
  expect(shell.openPath).toHaveBeenCalledWith("/downloads/private/test");
});

it.each([true, false])("keeps the Linux download only when manual installation is needed (automatic %s)", async automatic => {
  const updates = setup("linux");
  const target = { file: "/private/Talos.AppImage", ino: 1, dev: 1, ctime: 1 };
  vi.mocked(imageTarget).mockResolvedValue(automatic ? target : null);
  await updates.check();
  await updates.install(false);
  if (automatic) {
    expect(replaceImage).toHaveBeenCalledWith(target, "/downloads/private/test", release.sha256);
    expect(rmdir).toHaveBeenCalledWith("/downloads/private");
    expect(app.relaunch).toHaveBeenCalledWith({ execPath: target.file, args: [] });
    expect(app.quit).toHaveBeenCalledOnce();
  } else {
    expect(chmod).toHaveBeenCalledWith("/downloads/private/test", 0o700);
    expect(shell.showItemInFolder).toHaveBeenCalledOnce();
    expect(rm).not.toHaveBeenCalled();
    expect(app.quit).not.toHaveBeenCalled();
  }
});

it("aborts a download on quit and waits for cleanup", async () => {
  const updates = setup("linux");
  vi.mocked(downloadRelease).mockImplementation((_release, _file, _progress, signal) =>
    new Promise((_, reject) => signal!.addEventListener("abort", () => reject(new Error("aborted")))));
  await updates.check();
  const result = expect(updates.install(false)).rejects.toThrow("aborted");
  await vi.waitFor(() => expect(downloadRelease).toHaveBeenCalledOnce());
  await updates.close();
  expect(rm).toHaveBeenCalledWith("/downloads/private", { recursive: true, force: true });
  await result;
});
