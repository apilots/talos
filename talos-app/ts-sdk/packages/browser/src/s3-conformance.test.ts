import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it } from "vitest";

import type { AppProtocol } from "./index";
import { runS3Scenario, type S3ScenarioInput } from "./s3-conformance-runner";

interface RecordedRequest {
  method: string;
  path: string;
  query: URLSearchParams;
  computer: string | null;
  accept: string | null;
  authOk: boolean;
  afterLogout: boolean;
  body: Record<string, unknown> | null;
}

const PREVIEW_BYTES = Buffer.from("Talos preview payload 0123456789abcdef");

function makeP9Event(seq: number, sessionId = "demo-session", turnId = "demo-turn"): AppProtocol.TimelineEvent {
  return {
    eventId: `ev_${String(seq).padStart(20, "0")}`,
    eventSeq: seq,
    persistedAt: 1735560000 + seq,
    event: {
      type: "agent",
      data: {
        identity: { sessionId, turnId },
        sequence: seq,
        occurredAt: 1735560000 + seq,
        payload: { type: "turnStarted", data: {} },
      },
    },
  };
}

function makeP9ActiveTurn(sessionId: string, turnId: string): AppProtocol.ActiveTurnSnapshot {
  return {
    identity: { sessionId, turnId },
    automationInput: null,
    initialMessageId: null,
    state: "running",
    cancellationRequested: false,
    lastEventId: "ev_00000000000000000001",
    updatedAt: 1735560001,
    lastSequence: 1,
    lastEventSeq: 1,
    messages: [],
    metrics: {
      modelRounds: 1,
      toolCalls: 0,
      toolSuccesses: 0,
      toolErrors: 0,
      usage: { input_tokens: 0, output_tokens: 0, total_tokens: 0 },
      context: null,
      durationMs: null,
    },
    pendingInput: null,
    notices: [],
  };
}

async function readJsonBody(req: IncomingMessage): Promise<Record<string, unknown> | null> {
  const chunks: Buffer[] = [];
  for await (const chunk of req) chunks.push(Buffer.from(chunk as Uint8Array));
  if (!chunks.length) return null;
  return JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
}

function sendJson(res: ServerResponse, status: number, payload: unknown): void {
  const body = JSON.stringify(payload);
  res.writeHead(status, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) });
  res.end(body);
}

const servers: Array<ReturnType<typeof createServer>> = [];

afterEach(async () => {
  await Promise.all(
    servers.splice(0).map((s) => {
      s.closeAllConnections();
      return new Promise<void>((done) => s.close(() => done()));
    }),
  );
});

async function startP9Server(scenario: string, secret: string) {
  const trace: RecordedRequest[] = [];
  let loggedOut = false, sseCount = 0, startCount = 0, previewAborted = false, closedAfterAbort = false;
  let previewAbortWait: Promise<void> | null = null;
  let resolvePreviewAbort: (() => void) | null = null;

  const server = createServer((req, res) => {
    void (async () => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      const body = req.method === "POST" ? await readJsonBody(req) : null;
      const authOk = req.headers.authorization === `Bearer ${secret}` && !loggedOut;
      trace.push({
        method: req.method ?? "GET",
        path: url.pathname,
        query: url.searchParams,
        computer: typeof req.headers["x-talos-computer"] === "string" ? req.headers["x-talos-computer"] : null,
        accept: typeof req.headers.accept === "string" ? req.headers.accept : null,
        authOk,
        afterLogout: loggedOut && url.pathname !== "/v1/auth/logout",
        body,
      });

      if (url.pathname === "/v1/capabilities") {
        sendJson(res, 200, {
          status: "success",
          data: {
            relay: scenario !== "unsupported-method-or-version",
            sessionArtifacts: scenario !== "unsupported-method-or-version",
            swarm: false,
          },
        });
        return;
      }
      if (url.pathname === "/v1/auth/logout" && req.method === "POST") {
        loggedOut = true;
        sendJson(res, 200, { status: "success", data: { loggedOut: true } });
        return;
      }
      if (!authOk) {
        sendJson(res, 401, { status: "error", error: { code: "unauthorized", message: "Revoked", localization: null } });
        return;
      }
      if (url.pathname === "/v1/sessions/demo-session/history") {
        sendJson(res, 200, { status: "success", data: { historyGeneration: 3, data: [], nextCursor: null, lastStableEventId: null } });
        return;
      }
      if (url.pathname === "/v1/sessions/demo-session/events") {
        const attempt = ++sseCount;
        res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-cache", Connection: "close" });
        if (scenario === "target-isolation-and-logout") {
          const ev1 = makeP9Event(1);
          res.write(`id: ${ev1.eventId}\ndata: ${JSON.stringify(ev1)}\n\n`);
          setTimeout(() => {
            if (!res.writableEnded) {
              const ev99 = makeP9Event(99);
              res.write(`id: ${ev99.eventId}\ndata: ${JSON.stringify(ev99)}\n\n`);
              res.end();
            }
          }, 50);
          return;
        }
        const ev = makeP9Event(attempt === 1 && !url.searchParams.get("after_event_id") ? 1 : 3);
        const tail = ev.eventSeq === 3 ? "\ndata: [DONE]\n\n" : "\n";
        res.end(`id: ${ev.eventId}\ndata: ${JSON.stringify(ev)}\n${tail}`);
        return;
      }
      if (url.pathname === "/v1/sessions/demo-session/timeline/recovery") {
        sendJson(res, 200, {
          status: "success",
          data: {
            activeTurn: null,
            replay: {
              cursorStatus: "current",
              events: [makeP9Event(1), makeP9Event(2)],
              highWaterMarkEventId: "ev_00000000000000000002",
              lastEventSeq: 2,
              nextCursor: null,
            },
          },
        });
        return;
      }
      if (url.pathname === "/v1/turns/start" && req.method === "POST") {
        startCount += 1;
        req.socket.destroy();
        return;
      }
      if (url.pathname === "/v1/sessions/demo-session/active-turn") {
        sendJson(res, 200, {
          status: "success",
          data: {
            historyGeneration: 3,
            activeTurn: startCount >= 1 ? makeP9ActiveTurn("demo-session", "demo-turn") : null,
            lastCompletedEventSeq: 1,
            latestEventId: "ev_00000000000000000001",
          },
        });
        return;
      }
      if (url.pathname === "/v1/file-previews" && req.method === "POST") {
        sendJson(res, 200, {
          status: "success",
          data: {
            previewId: "demo-preview-1",
            entryPath: "report.txt",
            resourceBaseUrl: null,
            document: null,
            expiresAt: 1893456000,
            metadata: { name: "report.txt", mimeType: "text/plain", sizeBytes: PREVIEW_BYTES.length },
          },
        });
        return;
      }
      if (url.pathname === "/v1/file-previews/read" && req.method === "POST") {
        const offset = Number(body?.offset ?? 0);
        const reqLimit = Number(body?.limit ?? PREVIEW_BYTES.length);
        const limit = offset === 0 && reqLimit > 16 ? 16 : reqLimit;
        if (offset > 0) {
          previewAbortWait = new Promise<void>((r) => { resolvePreviewAbort = r; });
          res.on("close", () => { if (!res.writableEnded) { previewAborted = true; resolvePreviewAbort?.(); } });
          return;
        }
        const slice = PREVIEW_BYTES.subarray(offset, offset + limit);
        sendJson(res, 200, { status: "success", data: { offset, dataBase64: slice.toString("base64"), metadata: { name: "report.txt", mimeType: "text/plain", sizeBytes: PREVIEW_BYTES.length } } });
        return;
      }
      if (url.pathname === "/v1/file-previews/close" && req.method === "POST") {
        if (previewAbortWait && !previewAborted) {
          let timer: ReturnType<typeof setTimeout> | undefined;
          await Promise.race([previewAbortWait, new Promise<void>((r) => { timer = setTimeout(r, 250); })]);
          clearTimeout(timer);
        }
        closedAfterAbort = previewAborted;
        sendJson(res, 200, { status: "success", data: { closed: true } });
        return;
      }
      sendJson(res, 404, { status: "error", error: { code: "resourceNotFound", message: "Unmatched", localization: null } });
    })();
  });
  servers.push(server);
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const { port } = server.address() as AddressInfo;
  return { origin: `http://127.0.0.1:${port}`, trace, get previewAborted() { return previewAborted; }, get closedAfterAbort() { return closedAfterAbort; } };
}

function baseInput(secret: string): S3ScenarioInput {
  return {
    targetComputer: "computer-a",
    alternateComputer: "computer-b",
    sessionId: "demo-session",
    previewId: "demo-preview-1",
    entryPath: "report.txt",
    bearerToken: secret,
    casePayloads: {
      "project-first-turn": {
        nodeId: "demo-mac",
        providerKind: "kernel",
        sessionId: "demo-session",
        projectId: "demo-project",
        currentDirectory: null,
        clientRequestId: "demo-admission-1",
        modelSelection: null,
        userPermissionMode: "askForApproval",
        input: { content: [{ type: "text", text: "Summarize." }] },
      },
    },
  };
}

describe("S3 TypeScript conformance runner against P9 loopback server", () => {
  it("passes target-isolation-and-logout with zero post-logout dispatches", async () => {
    const { origin, trace } = await startP9Server("target-isolation-and-logout", "tok-1");
    const result = await runS3Scenario(origin, "target-isolation-and-logout", baseInput("tok-1"));
    expect(result).toEqual({ status: "ok", lateReplyDiscarded: true });
    expect(trace.filter((r) => r.path.startsWith("/v1/sessions/")).every((r) => r.computer === "computer-a")).toBe(true);
    expect(trace.some((r) => r.path === "/v1/auth/logout")).toBe(true);
    expect(trace.some((r) => r.afterLogout)).toBe(false);
  });

  it("passes history-and-timeline-resume with ordered deduplicated P9 events", async () => {
    const { origin, trace } = await startP9Server("history-and-timeline-resume", "tok-2");
    const result = await runS3Scenario(origin, "history-and-timeline-resume", baseInput("tok-2"));
    expect(result).toEqual({ status: "ok", receivedEventIds: ["ev_00000000000000000001", "ev_00000000000000000002", "ev_00000000000000000003"] });
    expect(trace.some((r) => r.path.endsWith("/timeline/recovery") && r.query.get("after_event_id") === "ev_00000000000000000001")).toBe(true);
    expect(trace.some((r) => r.path.endsWith("/events") && r.query.get("after_event_id") === "ev_00000000000000000002")).toBe(true);
  });

  it("passes write-uncertain-reconcile without duplicate start dispatch", async () => {
    const { origin, trace } = await startP9Server("write-uncertain-reconcile", "tok-3");
    const result = await runS3Scenario(origin, "write-uncertain-reconcile", baseInput("tok-3"));
    expect(result).toEqual({ status: "ok", writeUncertain: true, reconciledTurnId: "demo-turn" });
    const starts = trace.filter((r) => r.path === "/v1/turns/start");
    expect(starts).toHaveLength(1);
    expect(starts[0]?.body?.clientRequestId).toBe("demo-admission-1");
  });

  it("passes preview-cancel-and-range on scoped computer", async () => {
    const srv = await startP9Server("preview-cancel-and-range", "tok-4");
    const result = await runS3Scenario(srv.origin, "preview-cancel-and-range", baseInput("tok-4"));
    expect(result).toEqual({ status: "ok", previewClosed: true, previewRangeBytes: 16 });
    expect(srv.previewAborted).toBe(true);
    expect(srv.closedAfterAbort).toBe(true);
    expect(srv.trace.every((r) => r.computer === "computer-a")).toBe(true);
  });

  it("passes unsupported-method-or-version before dispatching product requests", async () => {
    const { origin, trace } = await startP9Server("unsupported-method-or-version", "tok-5");
    const result = await runS3Scenario(origin, "unsupported-method-or-version", baseInput("tok-5"));
    expect(result).toEqual({ status: "error", errorCode: "unsupported_capability" });
    expect(trace.map((r) => r.path)).toEqual(["/v1/capabilities"]);
  });
});
