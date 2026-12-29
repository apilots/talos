import { updateDialog } from "./update-dialog";
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { chmod, mkdtemp, rename, rm, rmdir } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { app, shell } from "electron";
import type { DesktopUpdate, UpdateChannel, UpdateSettings } from "../../shared/desktop-updates";
import { checkRelease, downloadRelease, isDebianInstall, type DesktopRelease } from "./desktop-release";
import { imageTarget, replaceImage } from "./app-image-update";
import { resolveRendererEntryPath } from "./renderer-entry";

export function isUpdatePage(url: string) {
  if (!app.isPackaged) return false;
  const entry = resolveRendererEntryPath({ appPath: app.getAppPath(), dirname: "", isPackaged: true });
  return url.split("#")[0] === pathToFileURL(entry).href;
}

async function confirm(message: string, detail: string, action: string, zh: boolean) {
  const { response } = await updateDialog({
    type: "warning", message, detail, buttons: [action, zh ? "取消" : "Cancel"], cancelId: 1, defaultId: 0,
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
  private checking?: Promise<string | null>;
  private channel?: UpdateChannel;

  settings(channel?: UpdateChannel): UpdateSettings {
    const file = path.join(app.getPath("userData"), "update-channel");
    if (!this.channel) {
      try {
        this.channel = readFileSync(file, "utf8") === "nightly" ? "nightly" : "stable";
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        this.channel = "stable";
      }
    }
    if (channel && channel !== this.channel) {
      if (this.installing) throw new Error("Installation in progress");
      writeFileSync(file, channel, { mode: 0o600 });
      this.channel = channel;
      this.checking = undefined;
      this.release = null;
      this.publish(null);
    }
    return { channel: this.channel, current: app.getVersion() };
  }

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

  async check(): Promise<string | null> {
    if (this.installing) {
      this.publish(this.state());
      return this.release?.version ?? null;
    }
    if (this.checking) return this.checking;
    const { current, channel } = this.settings();
    const pending = checkRelease(current, channel).then(release => {
      if (this.checking !== pending) return null;
      this.release = release;
      this.publish(this.state());
      return release?.version ?? null;
    }).catch(error => {
      if (this.checking === pending) {
        this.release = null;
        this.publish(null);
      }
      throw error;
    }).finally(() => {
      if (this.checking === pending) this.checking = undefined;
    });
    this.checking = pending;
    return pending;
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
        ? (zh ? "下载并验证后会打开安装包。请退出 Talos Desktop 和 TUI，将新版拖入“应用程序”。退出会中断本机正在运行的会话。"
          : "The verified disk image will open after download. Quit Talos Desktop and TUI, then drag the new app into Applications. Quitting interrupts active local sessions.")
        : isDebianInstall()
          ? (zh ? "下载并验证后，请退出 Talos Desktop 和 TUI，再用系统软件安装器升级 Debian 软件包。"
            : "After verification, quit Talos Desktop and TUI, then open the Debian package in your system installer.")
          : (zh ? "下载并验证后，你可以选择替换 AppImage 并重启。重启会中断本机正在运行的会话。"
            : "After download and verification, you can replace the AppImage and restart. Restarting interrupts active local sessions.");
      const message = zh ? `现在更新到 Talos Desktop ${release.version} 吗？` : `Update Talos Desktop to ${release.version} now?`;
      if (!await confirm(message, detail + `\n\n${size} MiB`, zh ? "更新" : "Update", zh)) return;
      progress(0);
      this.shutdown.signal.throwIfAborted();
      this.download = this.fetchAsset(release, progress);
      const file = await this.download;
      this.shutdown.signal.throwIfAborted();
      if (mac) {
        if (await shell.openPath(file)) throw new Error("Could not open verified disk image");
      } else if (isDebianInstall()) {
        shell.showItemInFolder(file);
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
