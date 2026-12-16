import { updateDialog } from "./update-dialog";
import { app, shell } from "electron";
import { releases } from "./desktop-release";

import type { VersionBlock } from "./version-block-reader";

export async function showVersionBlock(block: VersionBlock) {
  const zh = app.getLocale().startsWith("zh");
  if (block.reason === "UNKNOWN") {
    await updateDialog({
      type: "warning",
      message: zh ? "无法打开 Talos 数据目录" : "Cannot open the Talos data directory",
      detail: zh ? "请关闭其他 Talos 实例，确认版本一致后重新启动 Desktop。" :
        "Close other Talos instances, check that their versions match and restart Desktop.",
    });
    return;
  }
  const { reason, version } = block;
  if (reason === "BUSY") {
    await updateDialog({
      type: "warning",
      message: zh ? "Talos 的数据目录正在使用中" : "The Talos data directory is in use",
      detail: zh ? `请关闭正在使用此目录的 Talos ${version}，然后重新启动 Desktop。`
        : `Close Talos ${version} using this directory, then restart Desktop.`,
    });
    return;
  }
  const { response } = await updateDialog({
    type: "warning",
    message: zh ? `请升级至 Talos Desktop ${version} 或更高版本` : `Update to Talos Desktop ${version} or later`,
    detail: zh ? "此数据目录已由较新版本使用。安装新版后再启动 Desktop。"
      : "A newer version has used this data directory. Install the update before restarting Desktop.",
    buttons: [zh ? "查看下载" : "View downloads", zh ? "取消" : "Cancel"],
    cancelId: 1,
  });
  if (response === 0) await shell.openExternal(releases + (/^\d+\.\d+\.\d+(?:-[1-9]\d*)?$/.test(version) ? "/tag/v" + version : ""));
}
