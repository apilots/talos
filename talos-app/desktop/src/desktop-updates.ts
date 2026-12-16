import { updateDialog } from "./update-dialog";
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { chmod, mkdtemp, rename, rm, rmdir } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { app, shell } from "electron";
import type { DesktopUpdate } from "../../shared/desktop-updates";
import { checkRelease, downloadRelease, type DesktopRelease } from "./desktop-release";
import { imageTarget, replaceImage } from "./app-image-update";
import { resolveRendererEntryPath } from "./renderer-entry";

export function isUpdatePage(url: string) {
  if (!app.isPackaged) return false;
  const entry = resolveRendererEntryPath({ appPath: app.getAppPath(), dirname: "", isPackaged: true });
  return url.split("#")[0] === pathToFileURL(entry).href;
}

async function confirm(message: string, detail: string, action: string, zh: boolean) {
  const { response } = await updateDialog({
    type: "question", message, detail, buttons: [action, zh ? "取消" : "Cancel"], cancelId: 1, defaultId: 1,
  });
  return response === 0;
}

async function installLinux(file: string, sha256: string, zh: boolean) {
  const { APPIMAGE, APPDIR } = process.env;
  const target = APPIMAGE && APPDIR && path.isAbsolute(APPDIR) && process.execPath.startsWith(APPDIR + path.sep)
    ? await imageTarget(APPIMAGE).catch(() => null) : null;
  if (target && await confirm(zh ? "替换当前应用并重启？" : "Replace this AppImage and restart?",
    (zh ? "请先退出使用同一数据目录的 Talos TUI 和其他 Desktop 实例。"
      : "First quit Talos TUI and other Desktop instances using the same data directory.") + "\n\n" + target.file,
    zh ? "替换并重启" : "Replace and restart", zh)) {
    try {
      await replaceImage(target, file, sha256);
      await rm(file, { force: true }).then(() => rmdir(path.dirname(file)))
        .catch(error => console.error("AppImage download cleanup failed", error));
      app.relaunch({ execPath: target.file, args: [] });
      app.quit();
      return;
    } catch (error) {
      console.error("Automatic AppImage replacement failed", error);
    }
  }
  await chmod(file, 0o700);
  shell.showItemInFolder(file);
  await updateDialog({
    type: "info", message: zh ? "已验证新版 AppImage" : "The new AppImage has been verified",
    detail: zh ? "请退出 Talos TUI 和 Desktop，手动替换原文件后再启动。" : "Quit Talos TUI and Desktop, replace the old file manually, then reopen it.",
  });
}

export class DesktopUpdates {
  private release: DesktopRelease | null = null;
  private checking?: Promise<DesktopUpdate>;
  private installing = false;
  private readonly shutdown = new AbortController();
  private download?: Promise<string>;

  async close() {
    this.shutdown.abort();
    await this.download?.catch(() => undefined);
  }
  private progress: number | null = null;

  constructor(private readonly publish: (state: DesktopUpdate) => void) {}

  private state(): DesktopUpdate {
    return this.release && { version: this.release.version, progress: this.progress };
  }

  check(): Promise<DesktopUpdate> {
    if (this.installing) return Promise.resolve(this.state());
    this.checking ??= checkRelease(app.getVersion()).then(release => {
      this.release = release;
      this.publish(this.state());
      return this.state();
    }).catch(error => {
      this.release = null;
      this.publish(null);
      throw error;
    }).finally(() => { this.checking = undefined; });
    return this.checking;
  }

  async install(zh: boolean) {
    if (this.checking) await this.checking;
    const release = this.release;
    if (this.installing || this.shutdown.signal.aborted || !release) return;
    this.installing = true;
    const progress = (value: number | null) => {
      this.progress = value;
      this.publish(this.state());
    };
    try {
      const mac = process.platform === "darwin";
      const size = Math.ceil(release.size / 1024 ** 2);
      const detail = mac
        ? (zh ? "校验完成后会打开磁盘映像。请退出 Talos TUI 和 Desktop，再将新版拖入“应用程序”。"
          : "After verification, the disk image will open. Quit Talos TUI and Desktop, then drag the new app into Applications.")
        : (zh ? "校验完成后，你可以选择替换 AppImage 并重启。"
          : "After verification you can choose to replace the AppImage and restart.");
      if (!await confirm(zh ? `下载 Talos Desktop ${release.version}（${size} MiB）？`
        : `Download Talos Desktop ${release.version} (${size} MiB)?`, detail, zh ? "下载" : "Download", zh)) return;
      progress(0);
      this.shutdown.signal.throwIfAborted();
      this.download = this.fetchAsset(release, progress);
      const file = await this.download;
      this.shutdown.signal.throwIfAborted();
      if (mac) {
        if (await shell.openPath(file)) throw new Error("Could not open verified disk image");
      } else {
        await installLinux(file, release.sha256, zh);
      }
    } finally {
      this.download = undefined;
      this.installing = false;
      progress(null);
    }
  }

  private async fetchAsset(release: DesktopRelease, progress: (value: number) => void) {
    const directory = await mkdtemp(path.join(app.getPath("downloads"), "Talos-"));
    const file = path.join(directory, release.name);
    try {
      const partial = file + ".part";
      await downloadRelease(release, partial, progress, this.shutdown.signal);
      if (process.platform === "darwin") {
        // Node downloads do not acquire the browser quarantine attribute automatically.
        const stamp = Math.floor(Date.now() / 1000).toString(16);
        await promisify(execFile)("/usr/bin/xattr", ["-w", "com.apple.quarantine", `0083;${stamp};Talos;${randomUUID()}`, partial]);
      }
      this.shutdown.signal.throwIfAborted();
      await rename(partial, file);
      return file;
    } catch (error) {
      await rm(directory, { recursive: true, force: true });
      throw error;
    }
  }
}
