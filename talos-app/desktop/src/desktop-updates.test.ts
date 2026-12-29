import { mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { execFile } from "node:child_process";
import { imageTarget, replaceImage } from "./app-image-update";
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { app, dialog, shell } from "electron";
import { DesktopUpdates, isUpdatePage } from "./desktop-updates";
import { checkRelease, downloadRelease } from "./desktop-release";

vi.mock("electron", () => ({
  BaseWindow: { getFocusedWindow: () => null },
  app: { isPackaged: true, getAppPath: () => "/product", getVersion: () => "0.1.21", getPath: () => downloads, relaunch: vi.fn(), quit: vi.fn() },
  dialog: { showMessageBox: vi.fn() },
  shell: { openPath: vi.fn(), showItemInFolder: vi.fn() },
}));
vi.mock("./desktop-release", async importOriginal => ({
  ...await importOriginal<typeof import("./desktop-release")>(),
  checkRelease: vi.fn(),
  downloadRelease: vi.fn(),
}));
vi.mock("./app-image-update", () => ({ imageTarget: vi.fn(), replaceImage: vi.fn() }));
vi.mock("node:child_process", () => ({
  execFile: vi.fn((_file: string, _args: string[], done: (err: null) => void) => done(null)),
}));

const release = { version: "0.1.21-1", name: "test", size: 32, sha256: "a".repeat(64) };
let downloads: string;
beforeEach(async () => {
  downloads = await mkdtemp(path.join(tmpdir(), "talos-download-"));
  vi.mocked(downloadRelease).mockImplementation((_release, file) => writeFile(file, "verified"));
});
afterEach(async () => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
  await rm(downloads, { recursive: true, force: true });
});

it("limits updates to the packaged product page", () => {
  expect(isUpdatePage("file:///product/web/dist/index.html#/settings")).toBe(true);
  expect(isUpdatePage("https://example.org/")).toBe(false);
  expect(isUpdatePage("file:///product/web/dist/other.html")).toBe(false);
});

it("shares concurrent checks, waits for native confirmation and drops stale candidates on failure", async () => {
  const publish = vi.fn();
  const updates = new DesktopUpdates(publish);
  vi.mocked(checkRelease).mockResolvedValueOnce(release).mockRejectedValueOnce(new Error("offline"));
  vi.mocked(dialog.showMessageBox).mockResolvedValue({ response: 1, checkboxChecked: false });
  await Promise.all([updates.check(), updates.check()]);
  expect(checkRelease).toHaveBeenCalledOnce();
  expect(publish).toHaveBeenCalledExactlyOnceWith({ version: release.version, progress: null });
  expect(dialog.showMessageBox).not.toHaveBeenCalled();
  await Promise.all([updates.install(true), updates.install(true)]);
  await expect(updates.check()).rejects.toThrow("offline");
  expect(publish).toHaveBeenLastCalledWith(null);
  await updates.install(true);
  expect(dialog.showMessageBox).toHaveBeenCalledOnce();
  expect(dialog.showMessageBox).toHaveBeenCalledWith(expect.objectContaining({
    type: "warning", message: "现在更新到 Talos Desktop 0.1.21-1 吗？",
    buttons: ["更新", "取消"],
  }));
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

function setup(platform: string, execPath = "/mount/talos") {
  const env = { ...process.env, APPIMAGE: "/private/Talos.AppImage", APPDIR: "/mount" };
  vi.stubGlobal("process", Object.create(process, {
    platform: { value: platform }, env: { value: env }, execPath: { value: execPath },
  }));
  vi.mocked(checkRelease).mockResolvedValue(release);
  vi.mocked(dialog.showMessageBox).mockResolvedValue({ response: 0, checkboxChecked: false });
  return new DesktopUpdates(vi.fn());
}

it("reveals a verified Debian package without invoking AppImage replacement", async () => {
  const updates = setup("linux", "/opt/Talos/talos-desktop");
  await updates.check();
  await updates.install(false);
  expect(shell.showItemInFolder).toHaveBeenCalledOnce();
  expect(imageTarget).not.toHaveBeenCalled();
  expect(replaceImage).not.toHaveBeenCalled();
  expect(app.relaunch).not.toHaveBeenCalled();
});

it("waits for a pending check and opens the quarantined macOS image", async () => {
  const updates = setup("darwin");
  await Promise.all([updates.check(), updates.install(true)]);
  expect(execFile).toHaveBeenCalledWith("/usr/bin/xattr", expect.arrayContaining(["com.apple.quarantine"]), expect.any(Function));
  const file = path.join(downloads, (await readdir(downloads))[0], release.name);
  expect(shell.openPath).toHaveBeenCalledWith(file);
  expect(await readFile(file, "utf8")).toBe("verified");
});

it.each([true, false])("keeps the Linux download only when manual installation is needed (automatic %s)", async automatic => {
  const updates = setup("linux");
  const target = { file: "/private/Talos.AppImage", ino: 1, dev: 1, ctime: 1 };
  vi.mocked(imageTarget).mockResolvedValue(automatic ? target : null);
  await updates.check();
  await updates.install(false);
  if (automatic) {
    expect(replaceImage).toHaveBeenCalledWith(target, expect.any(String), release.sha256);
    expect(await readdir(downloads)).toEqual([]);
    expect(app.relaunch).toHaveBeenCalledWith({ execPath: target.file, args: [] });
    expect(app.quit).toHaveBeenCalledOnce();
  } else {
    const file = path.join(downloads, (await readdir(downloads))[0], release.name);
    expect(shell.showItemInFolder).toHaveBeenCalledWith(file);
    expect((await stat(file)).mode & 0o777).toBe(0o700);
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
  expect(await readdir(downloads)).toEqual([]);
  await result;
});

it("persists channel changes and discards checks from a previous channel", async () => {
  const publish = vi.fn();
  const updates = new DesktopUpdates(publish);
  expect(updates.settings().channel).toBe("stable");
  updates.settings("nightly");
  expect(new DesktopUpdates(publish).settings().channel).toBe("nightly");
  let complete!: (value: typeof release) => void;
  vi.mocked(checkRelease).mockReturnValueOnce(new Promise(resolve => { complete = resolve; }))
    .mockResolvedValueOnce(null);
  const pending = updates.check();
  expect(checkRelease).toHaveBeenCalledWith("0.1.21", "nightly");
  updates.settings("stable");
  await updates.check();
  complete({ ...release, version: "0.1.22-nightly.20261229" });
  await pending;
  expect(publish).toHaveBeenLastCalledWith(null);
  expect(new DesktopUpdates(publish).settings().channel).toBe("stable");
});
