import { copyFile, lstat, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const MAX_SQLITE_BYTES = 512 * 1024 * 1024;

function isNotFoundError(error: unknown): boolean {
  return typeof error === "object" && error !== null && (error as NodeJS.ErrnoException).code === "ENOENT";
}

async function copyRegularFile(source: string, destination: string, maxBytes: number): Promise<void> {
  const stat = await lstat(source);
  if (!stat.isFile() || stat.size > maxBytes) {
    throw new Error("Browser database file is unavailable or exceeds the safety limit.");
  }
  await copyFile(source, destination);
}

/**
 * Copy a browser SQLite database (and WAL/SHM sidecars) into a private
 * temporary directory asynchronously before opening read-only, so external
 * profile files are never locked or mutated and the main thread is not blocked
 * on disk copy I/O. If a `-wal` file exists, failing to copy it aborts the
 * snapshot rather than opening an incomplete database.
 */
export async function withSqliteSnapshot<T>(
  sourceDbPath: string,
  reader: (db: DatabaseSync) => T | Promise<T>,
): Promise<T> {
  const tempDir = await mkdtemp(path.join(tmpdir(), "talos-browser-import-"));
  const dbName = path.basename(sourceDbPath);
  const copyPath = path.join(tempDir, dbName);
  let db: DatabaseSync | undefined;
  try {
    await copyRegularFile(sourceDbPath, copyPath, MAX_SQLITE_BYTES);

    // If a -wal file exists, it contains uncheckpointed writes and MUST copy cleanly.
    const walSource = `${sourceDbPath}-wal`;
    let walPresent = false;
    try {
      await lstat(walSource);
      walPresent = true;
    } catch (error) {
      if (!isNotFoundError(error)) {
        throw new Error("Browser database WAL sidecar could not be inspected.");
      }
    }
    if (walPresent) {
      await copyRegularFile(walSource, `${copyPath}-wal`, MAX_SQLITE_BYTES);
    }

    // -shm is a transient index recreated by SQLite if absent; copy best-effort.
    const shmSource = `${sourceDbPath}-shm`;
    try {
      await copyRegularFile(shmSource, `${copyPath}-shm`, MAX_SQLITE_BYTES);
    } catch {
      // Optional sidecar.
    }

    db = new DatabaseSync(copyPath, { readOnly: true, readBigInts: true });
    return await reader(db);
  } finally {
    try {
      db?.close();
    } catch {
      // Best-effort close before temp cleanup.
    }
    await rm(tempDir, { recursive: true, force: true });
  }
}
