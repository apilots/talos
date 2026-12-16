import { createHash } from "node:crypto";
import { constants, createReadStream } from "node:fs";
import { access, chmod, copyFile, lstat, mkdtemp, open, realpath, rename, rm } from "node:fs/promises";
import path from "node:path";

// APPIMAGE is inherited environment data. Only replace an owned type-2 image in a private directory.
export async function imageTarget(file: string) {
  if (!path.isAbsolute(file) || !file.endsWith(".AppImage") || /[\r\n]/.test(file) || await realpath(file) !== file) return null;
  const directory = path.dirname(file);
  const parent = await lstat(directory);
  const image = await lstat(file);
  const uid = process.getuid?.();
  if (uid === undefined || uid === 0 || parent.uid !== uid || image.uid !== uid
    || (parent.mode & 0o022) || (image.mode & 0o6022) || !image.isFile() || image.nlink !== 1) return null;
  await access(directory, constants.W_OK | constants.X_OK);
  await access(file, constants.W_OK | constants.X_OK);
  const handle = await open(file, constants.O_RDONLY | constants.O_NOFOLLOW);
  try {
    const { buffer } = await handle.read(Buffer.alloc(11), 0, 11, 0);
    if (buffer.readUInt32BE(0) !== 0x7f454c46 || !buffer.subarray(8).equals(Buffer.from([65, 73, 2]))) return null;
  } finally {
    await handle.close();
  }
  return { file, ino: image.ino, dev: image.dev, ctime: image.ctimeMs };
}

export async function replaceImage(target: NonNullable<Awaited<ReturnType<typeof imageTarget>>>, source: string, sha256: string) {
  const stage = await mkdtemp(path.join(path.dirname(target.file), ".talos-update-"));
  const copy = path.join(stage, "Talos.AppImage");
  try {
    await copyFile(source, copy, constants.COPYFILE_EXCL);
    const digest = createHash("sha256");
    for await (const bytes of createReadStream(copy) as AsyncIterable<Buffer>) digest.update(bytes);
    if (digest.digest("hex") !== sha256) throw new Error("Staged AppImage failed verification");
    await chmod(copy, 0o755);
    const current = await imageTarget(target.file);
    if (!current || current.dev !== target.dev || current.ino !== target.ino || current.ctime !== target.ctime) {
      throw new Error("AppImage changed during upgrade");
    }
    await rename(copy, target.file);
  } finally {
    await rm(stage, { recursive: true, force: true }).catch(error => console.error("AppImage cleanup failed", error));
  }
}
