import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { link, lstat, mkdir, open, unlink } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

// Match talos_config::resolve_talos_home and connections_client::enrolled.
export function unixRouteHome() {
  const home = process.env.TALOS_HOME ?? "~/.talos";
  return home.replace(/^~(?=\/|$)/, () => homedir()).replace(/\/+$/, "");
}

const invalid = () => new Error("Unsafe or invalid Computer device storage.");

async function checkDirectory(directory: string, forbidden: number) {
  const info = await lstat(directory);
  if (!info.isDirectory() || info.uid !== process.geteuid!() || (info.mode & forbidden)) throw invalid();
}

async function readKey(file: string) {
  const handle = await open(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK | constants.O_NOCTTY);
  try {
    let info = await handle.stat();
    // Publishing with link + unlink has a short two-name window.
    for (let i = 0; info.nlink === 2 && i < 5; i++) {
      await delay(5);
      info = await handle.stat();
    }
    if (!info.isFile() || info.nlink !== 1 || (info.uid !== process.geteuid!() && info.uid !== 0) ||
        ![0o400, 0o600].includes(info.mode & 0o7777) || info.size !== 48) throw invalid();
    const bytes = Buffer.alloc(48);
    if ((await handle.read(bytes)).bytesRead !== bytes.length) throw invalid();
    return bytes;
  } finally {
    await handle.close();
  }
}

async function publish(file: string, bytes: Buffer) {
  const temp = file + "." + randomUUID();
  const handle = await open(temp, "wx", 0o600);
  try {
    await handle.writeFile(bytes);
    await handle.sync();
    // Never overwrite a key concurrently installed by the CLI or app-server.
    await link(temp, file).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== "EEXIST") throw error;
    });
  } finally {
    try { await unlink(temp); } finally { await handle.close(); }
  }
}

function parseKey(bytes: Buffer) {
  const key = createPrivateKey({ key: bytes, format: "der", type: "pkcs8" });
  if (key.asymmetricKeyType !== "ed25519" || !key.export({ format: "der", type: "pkcs8" }).equals(bytes)) throw invalid();
  return key;
}

/** Shared with Rust only on Unix. The private key never crosses the renderer bridge. */
export async function unixRouteDevice(issuer: string, userId: string, previous?: Buffer) {
  const home = unixRouteHome();
  if (!path.isAbsolute(home) || home.split("/").includes("..")) throw invalid();
  await mkdir(home, { recursive: true, mode: 0o700 });
  await checkDirectory(home, 0o022);
  const directory = path.join(home, "connection-devices");
  await mkdir(directory, { mode: 0o700 }).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== "EEXIST") throw error;
  });
  await checkDirectory(directory, 0o077);
  const name = createHash("sha256").update(issuer + "\n" + userId).digest("base64url");
  const file = path.join(directory, name + ".pk8");
  const bytes = await readKey(file).catch(async (error: NodeJS.ErrnoException) => {
    if (error.code !== "ENOENT") throw error;
    const privateKey = previous ? parseKey(previous) : generateKeyPairSync("ed25519").privateKey;
    await publish(file, privateKey.export({ format: "der", type: "pkcs8" }));
    return readKey(file);
  });
  const publicKey = createPublicKey(parseKey(bytes)).export({ format: "der", type: "spki" });
  return {
    privateKey: await crypto.subtle.importKey("pkcs8", bytes, "Ed25519", false, ["sign"]),
    publicKey: await crypto.subtle.importKey("spki", publicKey, "Ed25519", true, ["verify"]),
  };
}
