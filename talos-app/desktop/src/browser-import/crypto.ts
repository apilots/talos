import { execFile } from "node:child_process";
import { createDecipheriv, createHash, pbkdf2Sync } from "node:crypto";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { BrowserImportIssueCode } from "@talos/sdk-app-server/desktop";
import type { BrowserCatalogEntry } from "./catalog";

const execFileAsync = promisify(execFile);

export class BrowserDecryptError extends Error {
  constructor(
    readonly code: BrowserImportIssueCode,
    message: string,
  ) {
    super(message);
    this.name = "BrowserDecryptError";
  }
}

export interface OsSecretProvider {
  getMacKeychainSecret(service: string): Promise<string | null> | string | null;
  getLinuxSecret(appName: string): Promise<string | null> | string | null;
  unprotectWindowsDpapi(encryptedBytes: Buffer): Promise<Buffer | null> | Buffer | null;
}

export const defaultOsSecretProvider: OsSecretProvider = {
  async getMacKeychainSecret(service) {
    try {
      const { stdout } = await execFileAsync(
        "/usr/bin/security",
        ["find-generic-password", "-w", "-s", service],
        { encoding: "utf8", timeout: 10_000 },
      );
      return stdout.trim() || null;
    } catch {
      return null;
    }
  },
  async getLinuxSecret(appName) {
    for (const args of [
      ["lookup", "application", appName],
      ["lookup", "xdg:schema", "chrome_libsecret_os_crypt_password_v2", "application", appName],
    ]) {
      try {
        const { stdout } = await execFileAsync("secret-tool", args, {
          encoding: "utf8",
          timeout: 5_000,
        });
        const value = stdout.trim();
        if (value) return value;
      } catch {
        // Fall through to next lookup or peanuts fallback.
      }
    }
    return null;
  },
  async unprotectWindowsDpapi(encryptedBytes) {
    try {
      const b64 = encryptedBytes.toString("base64");
      const script =
        "Add-Type -AssemblyName System.Security; " +
        "$in = [Convert]::FromBase64String($env:TALOS_DPAPI_INPUT); " +
        "$out = [System.Security.Cryptography.ProtectedData]::Unprotect($in, $null, [System.Security.Cryptography.DataProtectionScope]::CurrentUser); " +
        "[Convert]::ToBase64String($out)";
      const { stdout } = await execFileAsync(
        "powershell.exe",
        ["-NoProfile", "-NonInteractive", "-Command", script],
        {
          encoding: "utf8",
          env: { ...process.env, TALOS_DPAPI_INPUT: b64 },
          timeout: 10_000,
        },
      );
      const result = stdout.trim();
      return result ? Buffer.from(result, "base64") : null;
    } catch {
      return null;
    }
  },
};

const CHROMIUM_SALT = "saltysalt";
const CHROMIUM_CBC_IV = Buffer.alloc(16, 0x20);
const LINUX_DEFAULT_SECRET = "peanuts";

export interface ChromiumDecryptor {
  decrypt(encryptedValue: Uint8Array, options?: { stripHostHash?: string }): Promise<string>;
}

async function readWindowsMasterKey(userDataDir: string, provider: OsSecretProvider): Promise<Buffer | null> {
  const localStatePath = path.join(userDataDir, "Local State");
  if (!existsSync(localStatePath)) return null;
  try {
    const parsed = JSON.parse(await readFile(localStatePath, "utf8")) as {
      os_crypt?: { encrypted_key?: unknown };
    };
    const encoded = parsed.os_crypt?.encrypted_key;
    if (typeof encoded !== "string" || !encoded) return null;
    const raw = Buffer.from(encoded, "base64");
    if (raw.subarray(0, 5).toString("utf8") !== "DPAPI") return null;
    return await provider.unprotectWindowsDpapi(raw.subarray(5));
  } catch {
    return null;
  }
}

function stripDomainHashIfPresent(decrypted: Buffer, hostKey?: string): string {
  if (hostKey && decrypted.length >= 32) {
    const expectedHash = createHash("sha256").update(hostKey, "utf8").digest();
    if (decrypted.subarray(0, 32).equals(expectedHash)) {
      return decrypted.subarray(32).toString("utf8");
    }
  }
  return decrypted.toString("utf8");
}

function decryptAes128Cbc(ciphertext: Buffer, key: Buffer): Buffer {
  const decipher = createDecipheriv("aes-128-cbc", key, CHROMIUM_CBC_IV);
  return Buffer.concat([decipher.update(ciphertext), decipher.final()]);
}

function decryptAes256Gcm(blob: Buffer, key: Buffer): Buffer {
  if (blob.length < 3 + 12 + 16) {
    throw new BrowserDecryptError("decryption_unavailable", "Encrypted browser value is truncated.");
  }
  const iv = blob.subarray(3, 15);
  const authTag = blob.subarray(blob.length - 16);
  const ciphertext = blob.subarray(15, blob.length - 16);
  const decipher = createDecipheriv("aes-256-gcm", key, iv);
  decipher.setAuthTag(authTag);
  return Buffer.concat([decipher.update(ciphertext), decipher.final()]);
}

export function createChromiumDecryptor(
  spec: BrowserCatalogEntry,
  userDataDir: string,
  platform: NodeJS.Platform = process.platform,
  provider: OsSecretProvider = defaultOsSecretProvider,
): ChromiumDecryptor {
  let cachedMacKeyPromise: Promise<Buffer | null> | undefined;
  let cachedLinuxV10Key: Buffer | undefined;
  let cachedLinuxV11KeyPromise: Promise<Buffer> | undefined;
  let cachedWinKeyPromise: Promise<Buffer | null> | undefined;

  const macKey = async (): Promise<Buffer> => {
    if (!cachedMacKeyPromise) {
      cachedMacKeyPromise = (async () => {
        const secret = spec.keychainService ? await provider.getMacKeychainSecret(spec.keychainService) : null;
        return secret ? pbkdf2Sync(secret, CHROMIUM_SALT, 1003, 16, "sha1") : null;
      })();
    }
    const resolved = await cachedMacKeyPromise;
    if (!resolved) {
      throw new BrowserDecryptError(
        "decryption_unavailable",
        `Could not access the system keychain entry for ${spec.displayName}.`,
      );
    }
    return resolved;
  };

  const linuxKey = async (version: "v10" | "v11"): Promise<Buffer> => {
    if (version === "v10") {
      cachedLinuxV10Key ??= pbkdf2Sync(LINUX_DEFAULT_SECRET, CHROMIUM_SALT, 1, 16, "sha1");
      return cachedLinuxV10Key;
    }
    if (!cachedLinuxV11KeyPromise) {
      cachedLinuxV11KeyPromise = (async () => {
        const secret = (spec.linuxSecretApp ? await provider.getLinuxSecret(spec.linuxSecretApp) : null) ?? LINUX_DEFAULT_SECRET;
        return pbkdf2Sync(secret, CHROMIUM_SALT, 1, 16, "sha1");
      })();
    }
    return cachedLinuxV11KeyPromise;
  };

  const winKey = async (): Promise<Buffer> => {
    if (!cachedWinKeyPromise) {
      cachedWinKeyPromise = readWindowsMasterKey(userDataDir, provider);
    }
    const resolved = await cachedWinKeyPromise;
    if (!resolved) {
      throw new BrowserDecryptError(
        "decryption_unavailable",
        `Could not decrypt the local encryption key for ${spec.displayName}.`,
      );
    }
    return resolved;
  };

  return {
    async decrypt(encryptedValue, options) {
      const buf = Buffer.from(encryptedValue);
      if (buf.length === 0) return "";
      const prefix = buf.subarray(0, 3).toString("utf8");

      if (prefix === "v20") {
        throw new BrowserDecryptError(
          "app_bound_encryption",
          `${spec.displayName} uses App-Bound Encryption on Windows, which cannot be decrypted externally.`,
        );
      }

      if (prefix !== "v10" && prefix !== "v11") {
        if (/^v\d\d$/.test(prefix)) {
          throw new BrowserDecryptError(
            "decryption_unavailable",
            `Unsupported encryption version (${prefix}) in ${spec.displayName}.`,
          );
        }
        if (platform === "win32") {
          const legacyPlain = await provider.unprotectWindowsDpapi(buf);
          if (!legacyPlain) {
            throw new BrowserDecryptError(
              "decryption_unavailable",
              `Could not decrypt legacy protected data from ${spec.displayName}.`,
            );
          }
          return stripDomainHashIfPresent(legacyPlain, options?.stripHostHash);
        }
        if (buf.includes(0)) {
          throw new BrowserDecryptError(
            "decryption_unavailable",
            `Unrecognized binary encrypted value in ${spec.displayName}.`,
          );
        }
        try {
          return new TextDecoder("utf-8", { fatal: true }).decode(buf);
        } catch {
          throw new BrowserDecryptError(
            "decryption_unavailable",
            `Unrecognized binary encrypted value in ${spec.displayName}.`,
          );
        }
      }

      try {
        let decrypted: Buffer;
        if (platform === "darwin") {
          decrypted = decryptAes128Cbc(buf.subarray(3), await macKey());
        } else if (platform === "win32") {
          decrypted = decryptAes256Gcm(buf, await winKey());
        } else {
          decrypted = decryptAes128Cbc(buf.subarray(3), await linuxKey(prefix));
        }
        return stripDomainHashIfPresent(decrypted, options?.stripHostHash);
      } catch (error) {
        if (error instanceof BrowserDecryptError) throw error;
        throw new BrowserDecryptError(
          "decryption_unavailable",
          `Could not decrypt protected data from ${spec.displayName}.`,
        );
      }
    },
  };
}
