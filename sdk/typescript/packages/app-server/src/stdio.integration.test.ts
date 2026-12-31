import { afterEach, describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";

import { StdioAppServerClient } from "./stdio";

describe("StdioAppServerClient integration", () => {
  const clients: StdioAppServerClient[] = [];

  afterEach(async () => {
    await Promise.all(clients.map((client) => client.close()));
    clients.length = 0;
  });

  it("creates a session, starts a turn, and receives app-server events", async () => {
    const { TALOS_E2E_APP_SERVER_BIN: command, TALOS_HOME: cwd } = process.env;
    if (!command || !cwd || process.env.TALOS_E2E_CASE_ID !== "09_app_server/sdk_stdio") {
      throw new Error("Run pnpm test:integration to prepare the isolated app-server and model.");
    }
    const client = new StdioAppServerClient({
      command, cwd,
      clientName: "talos-ts-sdk-integration",
      clientVersion: "0.1.5",
    });
    const stderr: string[] = [];
    client.transport.onStderr((chunk) => stderr.push(chunk));
    clients.push(client);

    try {
      await client.connect();
    } catch (error) {
      throw new Error(`${errorMessage(error)}\n${stderr.join("")}`);
    }
    const models = await client.listModels({ providerKind: "kernel" });
    expect(models.models.length).toBeGreaterThan(0);

    const sessionId = crypto.randomUUID();

    const events: AppProtocol.TimelineEvent[] = [];
    const unsubscribe = client.onEvent((event) => events.push(event));
    try {
      const admitted = await client.startTurn({
        sessionId,
        providerKind: "kernel",
        input: { content: [{ type: "text", text: "Answer exactly: ts-sdk-app-server-ok" }] },
        modelSelection: null,
        userPermissionMode: null,
        projectId: null,
        currentDirectory: null,
        clientRequestId: "ts-sdk-app-server-smoke",
      });
      // Admission creates the Session; replay covers events emitted before subscribing.
      await client.subscribeEvents({
        sessionId,
        turnId: admitted.turnId,
        sinceEventId: null,
        replayLimit: 50,
        closeWhenIdle: null,
        closeOnTerminal: null,
      });
      await waitFor(
        () => events.some((event) => event.event.type === "agent" && event.event.data.payload.type === "turnCompleted"),
        90_000,
      );
    } finally {
      unsubscribe();
    }

    await expect(client.closeSessionById(sessionId)).resolves.toEqual({ success: true });
    expect(events.some((event) => event.event.type === "agent" && event.event.data.payload.type === "turnStarted")).toBe(true);
    const text = events.flatMap(({ event }) => {
      if (event.type !== "agent" || event.data.payload.type !== "messageBlockDelta") return [];
      const { delta } = event.data.payload.data;
      return delta.type === "text" ? [delta.data] : [];
    }).join("");
    expect(text).toContain("ts-sdk-app-server-ok");
  }, 120_000);
});

async function waitFor(predicate: () => boolean, timeoutMs: number): Promise<void> {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (predicate()) {
      return;
    }
    await new Promise((resolve) => {
      setTimeout(resolve, 100);
    });
  }
  throw new Error("Timed out waiting for app-server event.");
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
