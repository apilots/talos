import { copyFileSync, existsSync, lstatSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const MAX_SQLITE_BYTES = 512 * 1024 * 1024;

function copyIfRegularFile(source: string, destination: string, maxBytes: number): boolean {
  if (!existsSync(source)) return false;
  const stat = lstatSync(source);
  if (!stat.isFile() || stat.size > maxBytes) {
    throw new Error("Browser database file is unavailable or exceeds the safety limit.");
  }
  copyFileSync(source, destination);
  return true;
}

/**
 * Copy a browser SQLite database (and optional WAL/SHM sidecars) into a private
 * temporary directory before opening read-only, so external profile files are
 * never locked or mutated.
 */
export function withSqliteSnapshot<T>(
  sourceDbPath: string,
  reader: (db: DatabaseSync) => T,
): T {
  const tempDir = mkdtempSync(path.join(tmpdir(), "talos-browser-import-"));
  const dbName = path.basename(sourceDbPath);
  const copyPath = path.join(tempDir, dbName);
  let db: DatabaseSync | undefined;
  try {
    if (!copyIfRegularFile(sourceDbPath, copyPath, MAX_SQLITE_BYTES)) {
      throw new Error("Browser database file does not exist.");
    }
    for (const suffix of ["-wal", "-shm"]) {
      const sidecar = `${sourceDbPath}${suffix}`;
      if (existsSync(sidecar)) {
        try {
          copyIfRegularFile(sidecar, `${copyPath}${suffix}`, MAX_SQLITE_BYTES);
        } catch {
          // Ignore unreadable sidecar if main DB is self-contained.
        }
      }
    }
    db = new DatabaseSync(copyPath, { readOnly: true, readBigInts: true });
    return reader(db);
  } finally {
    try {
      db?.close();
    } catch {
      // Best-effort close before temp cleanup.
    }
    rmSync(tempDir, { recursive: true, force: true });
  }
}
