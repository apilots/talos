import { afterEach, describe, expect, it, vi } from "vitest";
import { AppProtocol, createBrowserTalosClient, type TimelineEvent } from "./index";

afterEach(() => vi.unstubAllGlobals());

describe("authenticated Server recovery", () => {
  const baseUrl = "talos-cloud://server";
  const getToken = () => "session-token";
  const getUserId = () => "account-a";
  const success = (data: unknown) => Response.json({ status: "success", data });
  const unauthorized = () => new Response(null, { status: 401, statusText: "Unauthorized" });

  it("keeps discovery, authentication and the Computer directory on the Server", async () => {
    const health = { status: "healthy", service: "talos-connections", timestamp: "2026-12-30T00:00:00Z",
      auth_enabled: true, cloud_auth_url: null };
    const login = { login_id: "login/a", login_url: "https://cloud.talos.love/login", user_code: "test",
      expires_at_ms: 12345, interval_ms: 500 };
    const request = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json(health))
      .mockResolvedValueOnce(success(login))
      .mockResolvedValueOnce(success({ status: "pending", interval_ms: 500 }))
      .mockResolvedValueOnce(success({ success: true }))
      .mockResolvedValueOnce(success({ user: { user_id: getUserId() } }))
      .mockResolvedValueOnce(success({ data: [], nextCursor: null }))
      .mockResolvedValueOnce(success({ success: true }));
    const scoped = createBrowserTalosClient({ baseUrl, getToken, getUserId, fetch: request }).forComputer("computer-a");
    const { signal } = new AbortController();
    await expect(scoped.health(signal)).resolves.toEqual(health);
    expect(request.mock.calls[0][1]).toMatchObject({ signal, cache: "no-store" });
    const start = { client_name: "test", client_kind: "web" as const };
    await expect(scoped.auth.login.start(start)).resolves.toEqual(login);
    const id = { login_id: login.login_id };
    await expect(scoped.auth.login.status(id)).resolves.toMatchObject({ status: "pending" });
    await expect(scoped.auth.login.cancel(id)).resolves.toEqual({ success: true });
    await scoped.user.current();
    await scoped.computers.list();
    await scoped.auth.logout();
    expect(request.mock.calls.map(([url, init]) => [init?.method, (url instanceof Request ? url.url : url.toString()).slice(baseUrl.length), init?.body])).toEqual([
      ["GET", "/health", undefined],
      ["POST", "/v1/auth/login/start", JSON.stringify(start)],
      ["GET", "/v1/auth/login/status?login_id=login%2Fa", undefined],
      ["POST", "/v1/auth/login/cancel", JSON.stringify(id)],
      ["GET", "/v1/user", undefined],
      ["GET", "/v1/computers", undefined],
      ["POST", "/v1/auth/logout", undefined],
    ]);
    for (const [, init] of request.mock.calls) expect(new Headers(init?.headers).get("x-talos-computer")).toBeNull();
    for (const [, init] of request.mock.calls.slice(0, 4)) {
      expect(init?.credentials).toBe("omit");
      expect(new Headers(init?.headers).get("Authorization")).toBeNull();
    }
    for (const [, init] of request.mock.calls.slice(4)) {
      expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer session-token");
    }
    expect(scoped.auth.mcpOauthCallbackUrl({ state: "s", code: "a+b" })).toBe(baseUrl + "/v1/mcp/oauth/callback?state=s&code=a%2Bb");
  });

  it("reads binary preview ranges with the selected Computer and Server credentials", async () => {
    const bytes = new Uint8Array([255, 0, 127]);
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(new Response(bytes, {
      status: 206, headers: { "Content-Range": "bytes 7-9/10" },
    }));
    const scoped = createBrowserTalosClient({ baseUrl, getToken, fetch: request }).forComputer("computer-a");
    const signal = new AbortController().signal;
    await expect(scoped.files.preview.readResource({
      previewId: "preview", resourcePath: "assets/report #1", offset: 7, limit: 3,
    }, signal)).resolves.toEqual(bytes);
    const [[url, init]] = request.mock.calls;
    expect(url).toBe(baseUrl + "/v1/file-previews/resources/preview/assets/report%20%231");
    expect(init?.signal).toBe(signal);
    expect(init?.headers).toMatchObject({ Range: "bytes=7-9", Authorization: "Bearer session-token", "x-talos-computer": "computer-a" });
  });

  it("admits one keyed turn after verifying the Server user", async () => {
    const request = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(success({ user: { user_id: getUserId() } }))
      .mockResolvedValueOnce(success({ turnId: "turn-1" }));
    const client = createBrowserTalosClient({ baseUrl, getToken, getUserId, fetch: request });
    const turn: AppProtocol.StartTurnRequest = {
      providerKind: "kernel",
      sessionId: "session", input: { content: [{ type: "text", text: "hello" }] },
      userPermissionMode: null, modelSelection: null, projectId: null, currentDirectory: null, clientRequestId: null,
    };
    await client.user.current();
    await expect(client.turns.startWithIdempotencyKey(turn, "one-turn")).resolves.toMatchObject({ turnId: "turn-1" });
    expect(request.mock.calls.map(([url]) => url)).toEqual([
      baseUrl + "/v1/user", baseUrl + "/v1/turns/start",
    ]);
    expect(request.mock.calls[1][1]?.headers).toMatchObject({ "idempotency-key": "one-turn" });
    for (const [, init] of request.mock.calls) {
      expect(init?.redirect).toBe("error");
      expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer session-token");
    }
  });

  it("sends multipart progress uploads through an explicitly selected transport", async () => {
    const request = vi.fn<typeof fetch>().mockResolvedValueOnce(success({ file: {} }));
    const client = createBrowserTalosClient({ baseUrl, getToken, getUserId, fetch: request });
    await client.files.upload({ filename: "file.txt", scope: { type: "personal" }, tags: [], metadata: {} },
      new Uint8Array([1]), { onProgress: vi.fn() });
    expect(request.mock.calls[0][1]?.body).toBeInstanceOf(ReadableStream);
  });

  it.each(["https://server.example", baseUrl])("delivers each SSE event once across visibility and Server recovery at %s", async (serverUrl) => {
    const document = Object.assign(new EventTarget(), { hidden: false });
    vi.stubGlobal("document", document);
    vi.stubGlobal("window", { clearTimeout, setTimeout });
    let streamRequests = 0;
    const lastEventIds: Array<string | null> = [];
    const request = vi.fn<typeof fetch>( (input, init) => {
      const url = new URL((input instanceof Request ? input.url : input.toString()));
      if (url.pathname === "/v1/user") return Promise.resolve(success({ user: { user_id: getUserId() } }));
      lastEventIds.push(new Headers(init?.headers).get("last-event-id"));
      if (++streamRequests === 2) return Promise.resolve(unauthorized());

      // Match the gateway's query-first cursor selection during replay.
      const cursor = url.searchParams.get("after_event_id") ?? new Headers(init?.headers).get("last-event-id");
      const lastSequence = Number(cursor?.slice(3) ?? 0);
      const body = new ReadableStream<Uint8Array>({
        start(controller) {
          init?.signal?.addEventListener("abort", () => controller.error(init.signal?.reason), { once: true });
          for (let sequence = lastSequence + 1; sequence <= (streamRequests === 1 ? 3 : 4); sequence++) {
            const event: TimelineEvent = {
              eventId: `ev_${sequence}`, eventSeq: sequence, persistedAt: sequence,
              event: { type: "agent", data: {
                identity: { sessionId: "session", turnId: "turn" }, sequence, occurredAt: sequence,
                payload: { type: "turnStarted", data: {} },
              } },
            };
            controller.enqueue(new TextEncoder().encode(`id: ${event.eventId}\ndata: ${JSON.stringify(event)}\n\n`));
          }
        },
      });
      return Promise.resolve(new Response(body, { headers: { "content-type": "text/event-stream" } }));
    });
    const client = createBrowserTalosClient({ baseUrl: serverUrl, getToken, getUserId, fetch: request });
    const controller = new AbortController();
    const onOpen = vi.fn();
    const delivered: string[] = [];
    const subscription = client.turns.events("session", "ev_1", (event) => delivered.push(event.eventId), controller.signal, { onOpen, persistent: true });
    try {
      await vi.waitFor(() => expect(delivered).toEqual(["ev_2", "ev_3"]));
      document.hidden = true;
      document.dispatchEvent(new Event("visibilitychange"));
      // Browser visibility changes arrive in separate tasks after abort settles.
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
      expect(request.mock.calls[0][1]?.signal?.aborted).toBe(true);
      document.hidden = false;
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.waitFor(() => expect(delivered).toContain("ev_4"));

      expect(delivered).toEqual(["ev_2", "ev_3", "ev_4"]);
      expect(onOpen).toHaveBeenCalledTimes(2);
      expect(request.mock.calls[0][0]).toBe(serverUrl + "/v1/sessions/session/events?after_event_id=ev_1&close_when_idle=false");
      expect(request.mock.calls[3]).toEqual(request.mock.calls[1]);
      expect(new URL(((input) => input instanceof Request ? input.url : input.toString())(request.mock.calls[3][0])).searchParams.get("after_event_id")).toBe("ev_3");
      expect(lastEventIds).toEqual([null, "ev_3", "ev_3"]);
    } finally {
      controller.abort();
      await subscription;
    }
  });

  it("rejects upgradeRequired instead of sending unsigned route control requests when signNativeRequest is absent", async () => {
    const request = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(success({
        relay: true,
        sessionArtifacts: false,
        swarm: false,
        computerRoutes: { versions: [1], lanDirectVersions: [1] },
      }));
    const client = createBrowserTalosClient({
      baseUrl: "https://control.talos.test",
      getToken,
      getUserId,
      fetch: request,
      computerRoutes: {
        deviceProof: {
          getDeviceKeyId: () => "ed25519-pub:device-1",
          signDeviceProof: vi.fn(),
          signRequestProof: vi.fn(),
        },
        platform: {
          checkDirectEligibility: () => Promise.resolve({ eligible: false, reason: "platformVerificationUnavailable" }),
          verifyHostProof: () => Promise.resolve(true),
        },
      },
    });
    await expect(client.forComputer("computer-a").sessions.get({ sessionId: "s1" }))
      .rejects.toMatchObject({ kind: "upgradeRequired" });
    expect(request).toHaveBeenCalledTimes(1);
    expect(request.mock.calls[0][0]).toBe("https://control.talos.test/v1/capabilities");
  });
});
