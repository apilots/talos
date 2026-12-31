import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import type { AppProtocol } from "./index";

export interface S3ScenarioInput {
  targetComputer: string;
  alternateComputer?: string | null;
  sessionId: string;
  previewId?: string | null;
  entryPath?: string | null;
  bearerToken: string;
  casePayloads: Record<string, unknown>;
}

export interface S3ScenarioResult {
  status: "ok" | "error";
  errorCode?: string;
  lateReplyDiscarded?: boolean;
  receivedEventIds?: string[];
  reconciledTurnId?: string | null;
  admittedTurnId?: string;
  writeUncertain?: boolean;
  previewClosed?: boolean;
  previewRangeBytes?: number;
}

function ensureBrowserEventSourceGlobals(): void {
  const g = globalThis as Record<string, unknown>;
  if (typeof g.document === "undefined") {
    g.document = Object.assign(new EventTarget(), { hidden: false });
  }
  if (typeof g.window === "undefined") {
    g.window = { clearTimeout, setTimeout };
  }
}

function classifyError(error: unknown, sdk: typeof import("./index"), fallback = "sdk_error"): string {
  if (error instanceof sdk.TalosApiError) return error.code;
  if (error instanceof sdk.TalosHttpError) return `http_${error.status}`;
  return fallback;
}

function delay(ms: number): Promise<void> {
  return new Promise((done) => setTimeout(done, ms));
}

export async function runS3Scenario(
  origin: string,
  scenario: string,
  input: S3ScenarioInput,
): Promise<S3ScenarioResult> {
  ensureBrowserEventSourceGlobals();
  const sdk = await import("./index");

  let activeToken: string | null = input.bearerToken;
  const client = sdk.createBrowserTalosClient({
    baseUrl: origin,
    getToken: () => activeToken,
  });
  const scoped = client.forComputer(input.targetComputer);

  switch (scenario) {
    case "target-isolation-and-logout": {
      await scoped.sessions.historyById(input.sessionId);
      const scopeAbort = new AbortController();
      let loggedOut = false;
      let receivedAfterLogout = false;
      let firstEventSeen = false;
      let logoutPromise: Promise<void> | undefined;

      try {
        await scoped.turns.events(
          input.sessionId,
          undefined,
          () => {
            if (loggedOut) {
              receivedAfterLogout = true;
              return;
            }
            if (!firstEventSeen) {
              firstEventSeen = true;
              loggedOut = true;
              scopeAbort.abort();
              logoutPromise = client.auth.logout().finally(() => {
                activeToken = null;
              });
            }
          },
          scopeAbort.signal,
        );
      } catch (error) {
        scopeAbort.abort();
        if (logoutPromise) await logoutPromise;
        return {
          status: "error",
          errorCode: classifyError(error, sdk),
          lateReplyDiscarded: false,
        };
      }

      if (!logoutPromise) {
        scopeAbort.abort();
        return {
          status: "error",
          errorCode: "missing_initial_event",
          lateReplyDiscarded: false,
        };
      }

      await logoutPromise;
      await delay(120);
      // Confirm an already-aborted scope dispatches zero post-logout SSE requests.
      await scoped.turns.events(
        input.sessionId,
        undefined,
        () => {
          receivedAfterLogout = true;
        },
        scopeAbort.signal,
      );
      return {
        status: receivedAfterLogout ? "error" : "ok",
        ...(receivedAfterLogout ? { errorCode: "late_reply_delivered" } : {}),
        lateReplyDiscarded: !receivedAfterLogout,
      };
    }

    case "history-and-timeline-resume": {
      await scoped.sessions.historyById(input.sessionId);
      const seen = new Set<string>();
      const receivedEventIds: string[] = [];
      let cursor: string | undefined;

      const record = (event: AppProtocol.TimelineEvent) => {
        const validated = sdk.parseTimelineEvent(event);
        if (!seen.has(validated.eventId)) {
          seen.add(validated.eventId);
          receivedEventIds.push(validated.eventId);
        }
        cursor = validated.eventId;
      };

      try {
        await scoped.turns.events(input.sessionId, undefined, record);
        if (!cursor) {
          return {
            status: "error",
            errorCode: "missing_initial_event",
            receivedEventIds,
          };
        }
        const recovery = await scoped.sessions.recoverTimelineById(input.sessionId, cursor);
        for (const event of recovery.replay.events) {
          record(event);
        }
        const resumeCursor = recovery.replay.highWaterMarkEventId ?? cursor;
        await scoped.turns.events(input.sessionId, resumeCursor, record);
        return { status: "ok", receivedEventIds };
      } catch (error) {
        return {
          status: "error",
          errorCode: classifyError(error, sdk),
          receivedEventIds,
        };
      }
    }

    case "retry-admission": {
      const ack = await scoped.turns.retry(input.casePayloads["retry-user-message"] as AppProtocol.RetryTurnRequest);
      return ack.status === "accepted" && ack.sessionId === input.sessionId
        ? { status: "ok", admittedTurnId: ack.turnId }
        : { status: "error", errorCode: "invalid_admission" };
    }

    case "write-uncertain-reconcile": {
      const startRequest = input.casePayloads["project-first-turn"] as AppProtocol.StartTurnRequest;
      let writeUncertain = false;
      let reconciledTurnId: string | null = null;

      try {
        const ack = await scoped.turns.start(startRequest);
        reconciledTurnId = ack.turnId;
      } catch (error) {
        if (error instanceof sdk.TalosApiError || error instanceof sdk.TalosHttpError) {
          return {
            status: "error",
            errorCode: classifyError(error, sdk),
            writeUncertain: false,
            reconciledTurnId: null,
          };
        }
        writeUncertain = true;
      }

      if (writeUncertain) {
        const active = await scoped.sessions.activeTurnById(input.sessionId);
        reconciledTurnId = active.activeTurn?.identity?.turnId ?? null;
      }

      if (!reconciledTurnId) {
        return {
          status: "error",
          errorCode: "invalid_active_turn_shape",
          writeUncertain,
          reconciledTurnId: null,
        };
      }
      return { status: "ok", writeUncertain, reconciledTurnId };
    }

    case "preview-cancel-and-range": {
      const descriptor = await scoped.files.preview.prepare({
        source: { kind: "file", fileId: "demo-file" },
      });
      const readAbort = new AbortController();
      const stream = await scoped.files.preview.stream(descriptor, descriptor.entryPath, readAbort.signal);
      const iterator = stream.chunks[Symbol.asyncIterator]();
      const first = await iterator.next();
      if (first.done || !first.value) {
        return { status: "error", errorCode: "missing_preview_chunk", previewClosed: false };
      }
      const inFlight = iterator.next();
      await delay(50);
      readAbort.abort();
      let aborted = false;
      try {
        await inFlight;
      } catch {
        aborted = true;
      }
      await iterator.return?.();
      const closed = await scoped.files.preview.close({ previewId: descriptor.previewId });
      return {
        status: aborted && closed.closed ? "ok" : "error",
        ...(aborted && closed.closed ? {} : { errorCode: "preview_cancel_failed" }),
        previewClosed: closed.closed,
        previewRangeBytes: first.value.byteLength,
      };
    }

    case "supported-relay-discovery":
    case "unsupported-method-or-version": {
      const capabilities = await client.capabilities.read();
      if (!capabilities.relay) {
        return { status: "error", errorCode: "unsupported_capability" };
      }
      return { status: "ok" };
    }

    default:
      return { status: "error", errorCode: "unknown_scenario" };
  }
}

function registerTsExtensionResolver(): void {
  registerHooks({
    resolve(specifier, context, nextResolve) {
      if (
        specifier.startsWith(".") &&
        !specifier.endsWith(".ts") &&
        !specifier.endsWith(".js") &&
        context.parentURL?.startsWith("file:")
      ) {
        const base = resolve(dirname(fileURLToPath(context.parentURL)), specifier);
        if (existsSync(`${base}.ts`)) {
          return { url: pathToFileURL(`${base}.ts`).href, shortCircuit: true };
        }
        if (existsSync(`${base}/index.ts`)) {
          return { url: pathToFileURL(`${base}/index.ts`).href, shortCircuit: true };
        }
      }
      return nextResolve(specifier, context);
    },
  });
}

async function main(): Promise<void> {
  const origin = process.env.TALOS_S3_ORIGIN;
  const scenario = process.env.TALOS_S3_SCENARIO;
  const rawInput = process.env.TALOS_S3_INPUT;
  if (!origin || !scenario || !rawInput) {
    process.stdout.write(`${JSON.stringify({ status: "error", errorCode: "missing_env" })}\n`);
    process.exitCode = 1;
    return;
  }

  registerTsExtensionResolver();
  const input = JSON.parse(rawInput) as S3ScenarioInput;
  try {
    const result = await runS3Scenario(origin, scenario, input);
    const serialized = JSON.stringify(result).replaceAll(input.bearerToken, "[REDACTED]");
    process.stdout.write(`${serialized}\n`);
  } catch {
    process.stdout.write(`${JSON.stringify({ status: "error", errorCode: "unhandled_error" })}\n`);
    process.exitCode = 1;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  void main();
}
