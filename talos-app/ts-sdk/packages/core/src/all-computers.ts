import { TalosApiError, TalosHttpError } from "./adapters";
import { ErrorCode } from "./generated/app-protocol";

/**
 * Global sort key used to order and paginate resources across all Computers.
 *
 * Ordering is strictly deterministic:
 * `timestamp DESC, computerId ASC, resourceId ASC`.
 */
export interface AllComputersSortKey {
  /** Activity/creation timestamp in epoch milliseconds (sorted DESC). */
  timestamp: number;
  /** Immutable Computer ID (sorted ASC). */
  computerId: string;
  /** Immutable resource ID such as agentId, sessionId, or projectId (sorted ASC). */
  resourceId: string;
}

/** Descriptor for a Computer participating in an All Computers aggregation query. */
export interface ComputerDescriptor {
  nodeId: string;
  displayName: string;
  available: boolean;
}

/** Query parameters passed to each online Computer during All Computers pagination. */
export interface FetchComputerPageOptions {
  /** Maximum records requested from the Computer (`N + 1` for lookahead). */
  limit: number;
  /** Global sort boundary; only items strictly after this key belong in the page. */
  after?: AllComputersSortKey;
}

/** Reason a Computer could not contribute results to an All Computers page. */
export type UnavailableComputerReason = "offline" | "unreachable";

/** Metadata describing a Computer omitted or failing during an All Computers query. */
export interface UnavailableComputer {
  computerId: string;
  computerName: string;
  reason: UnavailableComputerReason;
  error?: string;
}

/** Aggregated resource item annotated with its owning Computer identity. */
export interface AggregatedComputerResource<T> {
  computerId: string;
  computerName: string;
  item: T;
}

/** Options for {@link aggregateAllComputersPage}. */
export interface AggregateAllComputersPageOptions<
  T,
  TComputer extends ComputerDescriptor = ComputerDescriptor,
> {
  computers: readonly TComputer[];
  limit: number;
  cursor?: string;
  fetchComputerPage: (
    computer: TComputer,
    options: FetchComputerPageOptions,
  ) => Promise<readonly T[]>;
  sortKeyOf: (item: T, computer: TComputer) => AllComputersSortKey;
}

/** Paginated result returned by {@link aggregateAllComputersPage}. */
export interface AggregateAllComputersPageResult<T> {
  items: Array<AggregatedComputerResource<T>>;
  nextCursor?: string;
  unavailableComputers: UnavailableComputer[];
}

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8", { fatal: true });

/**
 * Deterministic total ordering for All Computers resources:
 * `timestamp DESC, computerId ASC, resourceId ASC`.
 */
export function compareAllComputersSortKey(
  a: AllComputersSortKey,
  b: AllComputersSortKey,
): number {
  if (a.timestamp !== b.timestamp) {
    return a.timestamp > b.timestamp ? -1 : 1;
  }
  if (a.computerId !== b.computerId) {
    return a.computerId < b.computerId ? -1 : 1;
  }
  if (a.resourceId !== b.resourceId) {
    return a.resourceId < b.resourceId ? -1 : 1;
  }
  return 0;
}

function assertValidSortKey(key: AllComputersSortKey): void {
  if (
    typeof key.timestamp !== "number"
    || !Number.isFinite(key.timestamp)
    || typeof key.computerId !== "string"
    || key.computerId.length === 0
    || typeof key.resourceId !== "string"
    || key.resourceId.length === 0
  ) {
    throw new Error(
      "Invalid All Computers sort key: timestamp must be finite and IDs must be non-empty strings.",
    );
  }
}

function encodeBase64Url(bytes: Uint8Array): string {
  let binary = "";
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return globalThis
    .btoa(binary)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/g, "");
}

function decodeBase64Url(value: string): Uint8Array {
  if (!/^[A-Za-z0-9_-]+={0,2}$/.test(value)) {
    throw new Error("Invalid All Computers cursor: malformed base64url encoding.");
  }
  const normalized = value.replace(/-/g, "+").replace(/_/g, "/");
  const remainder = normalized.length % 4;
  if (remainder === 1) {
    throw new Error("Invalid All Computers cursor: invalid base64url length.");
  }
  const padded = remainder === 0 ? normalized : normalized + "=".repeat(4 - remainder);
  let binary: string;
  try {
    binary = globalThis.atob(padded);
  } catch (cause) {
    throw new Error("Invalid All Computers cursor: base64 decode failed.", { cause });
  }
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

/** Encode a global sort key into an opaque URL-safe base64 JSON cursor. */
export function encodeAllComputersCursor(key: AllComputersSortKey): string {
  assertValidSortKey(key);
  const payload = JSON.stringify({
    timestamp: key.timestamp,
    computerId: key.computerId,
    resourceId: key.resourceId,
  });
  return encodeBase64Url(textEncoder.encode(payload));
}

/** Decode and validate a global All Computers cursor back into its sort key. */
export function decodeAllComputersCursor(cursor: string): AllComputersSortKey {
  if (typeof cursor !== "string" || cursor.length === 0) {
    throw new Error("Invalid All Computers cursor: expected a non-empty string.");
  }
  const bytes = decodeBase64Url(cursor);
  let decodedText: string;
  try {
    decodedText = textDecoder.decode(bytes);
  } catch (cause) {
    throw new Error("Invalid All Computers cursor: invalid UTF-8 payload.", { cause });
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(decodedText) as unknown;
  } catch (cause) {
    throw new Error("Invalid All Computers cursor: invalid JSON payload.", { cause });
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new Error("Invalid All Computers cursor: payload must be a JSON object.");
  }
  const record = parsed as Record<string, unknown>;
  if (
    typeof record.timestamp !== "number"
    || !Number.isFinite(record.timestamp)
    || typeof record.computerId !== "string"
    || record.computerId.length === 0
    || typeof record.resourceId !== "string"
    || record.resourceId.length === 0
  ) {
    throw new Error("Invalid All Computers cursor: missing or invalid sort key fields.");
  }
  return {
    timestamp: record.timestamp,
    computerId: record.computerId,
    resourceId: record.resourceId,
  };
}

function normalizePageLimit(limit: number): number {
  if (!Number.isFinite(limit)) {
    return 1;
  }
  return Math.max(1, Math.floor(limit));
}

function formatErrorMessage(reason: unknown): string {
  if (reason instanceof Error) {
    return reason.message;
  }
  return String(reason);
}

const CLIENT_VALIDATION_ERROR_CODES = new Set<string>([
  ErrorCode.InvalidRequest,
  ErrorCode.InvalidRetryRequest,
  ErrorCode.InvalidCursor,
  ErrorCode.InvalidName,
  ErrorCode.InvalidPath,
]);

function isClientValidationError(error: unknown): boolean {
  if (error instanceof TalosApiError) {
    return CLIENT_VALIDATION_ERROR_CODES.has(error.code);
  }
  if (error instanceof TalosHttpError) {
    return error.status === 400;
  }
  if (typeof error === "object" && error !== null) {
    const candidate = error as { code?: unknown; status?: unknown };
    if (typeof candidate.code === "string" && CLIENT_VALIDATION_ERROR_CODES.has(candidate.code)) {
      return true;
    }
    if (candidate.status === 400) {
      return true;
    }
  }
  return false;
}

/**
 * Concurrently query all online Computers with a `N + 1` lookahead per source,
 * filter strictly after the decoded global boundary cursor, merge and sort in
 * deterministic global order, and emit at most `N` items.
 *
 * Unconsumed items beyond `N` are intentionally discarded so the next page
 * re-queries strictly after item `#N`'s global sort key with zero skipped items.
 */
export async function aggregateAllComputersPage<
  T,
  TComputer extends ComputerDescriptor = ComputerDescriptor,
>(
  options: AggregateAllComputersPageOptions<T, TComputer>,
): Promise<AggregateAllComputersPageResult<T>> {
  const pageSize = normalizePageLimit(options.limit);
  const after = options.cursor !== undefined
    ? decodeAllComputersCursor(options.cursor)
    : undefined;

  const onlineComputers: TComputer[] = [];
  const unavailableComputers: UnavailableComputer[] = [];

  for (const computer of options.computers) {
    if (computer.available) {
      onlineComputers.push(computer);
    } else {
      unavailableComputers.push({
        computerId: computer.nodeId,
        computerName: computer.displayName,
        reason: "offline",
      });
    }
  }

  const perComputerLimit = pageSize + 1;
  const fetchOptions: FetchComputerPageOptions = after
    ? { limit: perComputerLimit, after }
    : { limit: perComputerLimit };

  const settled = await Promise.allSettled(
    onlineComputers.map((computer) => options.fetchComputerPage(computer, fetchOptions)),
  );

  interface SortableEntry {
    sortKey: AllComputersSortKey;
    resource: AggregatedComputerResource<T>;
  }

  const merged: SortableEntry[] = [];
  for (let i = 0; i < settled.length; i += 1) {
    const computer = onlineComputers[i];
    const result = settled[i];
    if (result.status === "rejected") {
      if (isClientValidationError(result.reason)) {
        throw result.reason;
      }
      unavailableComputers.push({
        computerId: computer.nodeId,
        computerName: computer.displayName,
        reason: "unreachable",
        error: formatErrorMessage(result.reason),
      });
      continue;
    }

    for (const item of result.value) {
      const sortKey = options.sortKeyOf(item, computer);
      if (after && compareAllComputersSortKey(sortKey, after) <= 0) {
        continue;
      }
      merged.push({
        sortKey,
        resource: {
          computerId: computer.nodeId,
          computerName: computer.displayName,
          item,
        },
      });
    }
  }

  merged.sort((a, b) => compareAllComputersSortKey(a.sortKey, b.sortKey));

  const hasMore = merged.length > pageSize;
  const pageEntries = merged.slice(0, pageSize);
  const items = pageEntries.map((entry) => entry.resource);

  if (hasMore && pageEntries.length > 0) {
    const lastSortKey = pageEntries[pageEntries.length - 1].sortKey;
    return {
      items,
      nextCursor: encodeAllComputersCursor(lastSortKey),
      unavailableComputers,
    };
  }

  return {
    items,
    unavailableComputers,
  };
}

/** Format a cross-Computer Agent display label (`agent_name@computer_name`). */
export function formatAgentQualifiedName(agentName: string, computerName: string): string {
  const normalizedAgent = agentName.trim();
  const normalizedComputer = computerName.trim();
  if (!normalizedComputer) {
    return normalizedAgent;
  }
  return `${normalizedAgent}@${normalizedComputer}`;
}

/** Parse a cross-Computer Agent label (`agent_name@computer_name`), splitting on the last `@`. */
export function parseAgentQualifiedName(input: string): {
  agentName: string;
  computerName?: string;
} {
  const trimmed = input.trim();
  const separatorIndex = trimmed.lastIndexOf("@");
  if (separatorIndex === -1) {
    return { agentName: trimmed };
  }
  const agentName = trimmed.slice(0, separatorIndex).trim();
  const computerName = trimmed.slice(separatorIndex + 1).trim();
  if (!computerName) {
    return { agentName };
  }
  return { agentName, computerName };
}
