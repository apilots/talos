import { existsSync } from "node:fs";
import { registerHooks } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import type { AppProtocol, GatewayRpcMethodMap } from "./index";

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
  directoryNodeId?: string;
  lateReplyDiscarded?: boolean;
  receivedEventIds?: string[];
  reconciledTurnId?: string | null;
  admittedTurnId?: string;
  turnId?: string;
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

  let activeToken: string | null = scenario === "account-directory" ? null : input.bearerToken;
  const client = sdk.createBrowserTalosClient({
    baseUrl: origin,
    getToken: () => activeToken,
  });
  const scoped = client.forComputer(input.targetComputer);

  switch (scenario) {
    case "positive-operations": {
      const { runPositiveOperations } = await import("./positive-operations");
      await runPositiveOperations(scoped);
      return { status: "ok" };
    }

    case "account-directory": {
      const params = <M extends keyof GatewayRpcMethodMap>(method: M) =>
        input.casePayloads[method] as GatewayRpcMethodMap[M]["params"];
      await scoped.auth.login.start(params("auth/login/start"));
      await scoped.auth.login.status(params("auth/login/status"));
      await scoped.auth.login.cancel(params("auth/login/cancel"));
      activeToken = input.bearerToken;
      await scoped.user.current();
      await scoped.computers.local();
      await scoped.computers.list(params("computer/list"));
      await scoped.computers.create(params("computer/create"));
      const computer = await scoped.computers.read(params("computer/read"));
      await scoped.computers.rename(params("computer/rename"));
      await scoped.computers.setStatus(params("computer/setStatus"));
      await scoped.computers.rotateCredential(params("computer/rotateCredential"));
      await scoped.computers.delete(params("computer/delete"));
      return { status: "ok", directoryNodeId: computer.nodeId };
    }

    case "target-isolation-and-logout": {
      await scoped.sessions.historyById(input.sessionId);
      let receivedAfterLogout = false;
      let logout: Promise<void> | undefined;
      await scoped.turns.events(input.sessionId, undefined, () => {
        if (logout) receivedAfterLogout = true;
        else logout = scoped.auth.logout().finally(() => { activeToken = null; });
      });
      if (!logout) return { status: "error", errorCode: "missing_initial_event" };
      await logout;
      await delay(120);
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

    case "project-turn-admission": {
      const ack = await scoped.turns.start(input.casePayloads["project-first-turn"] as AppProtocol.StartTurnRequest);
      return ack.status === "accepted" && ack.sessionId === input.sessionId
        ? { status: "ok", turnId: ack.turnId }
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
      const marker = process.env.TALOS_S3_READ_STARTED;
      if (!marker) return { status: "error", errorCode: "missing_read_marker" };
      const descriptor = await scoped.files.preview.prepare({
        source: { kind: "file", fileId: "demo-file" },
      });
      const readAbort = new AbortController();
      const resource = { previewId: descriptor.previewId, resourcePath: descriptor.entryPath, limit: 16 };
      const first = await scoped.files.preview.readResource({ ...resource, offset: 0 });
      const { data } = await scoped.files.preview.readBytes({ ...resource, offset: 0 });
      const matches = first.byteLength === resource.limit && data.byteLength === resource.limit &&
        first.every((byte, index) => byte === data[index]);
      const inFlight = scoped.files.preview.readResource({ ...resource, offset: first.byteLength }, readAbort.signal)
        .then(() => false, (error: unknown) => error instanceof Error && error.name === "AbortError");
      const deadline = performance.now() + 1500;
      while (!existsSync(marker) && performance.now() < deadline) await delay(5);
      const started = existsSync(marker);
      readAbort.abort();
      const aborted = await inFlight;
      const closed = await scoped.files.preview.close({ previewId: descriptor.previewId });
      const passed = matches && started && aborted && closed.closed;
      return {
        status: passed ? "ok" : "error",
        ...(passed ? {} : { errorCode: "preview_cancel_failed" }),
        previewClosed: closed.closed,
        previewRangeBytes: first.byteLength,
      };
    }

    case "supported-relay-discovery": {
      const health = await scoped.health();
      const capabilities = await client.capabilities.read();
      if (health.status !== "healthy" || !capabilities.relay) {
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
