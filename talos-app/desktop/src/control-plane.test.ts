import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { once } from "node:events";
import { expect, it, vi } from "vitest";
import { createBrowserTalosClient, type FileUploadProgress } from "@talos/sdk-browser";
import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";
import type { DesktopAppServerController } from "./app-server-controller";
import { controlPlaneFetch } from "./control-plane";

it("reads public health through the configured Desktop Server transport", async () => {
  const server = createServer((request, response) => {
    response.setHeader("Content-Type", "application/json");
    response.end(JSON.stringify({ method: request.method, path: request.url, authorization: request.headers.authorization ?? null }));
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    const address = server.address();
    if (!address || typeof address === "string") throw new Error("The local Server did not bind a TCP port.");
    const invoke = vi.fn().mockResolvedValue({ controlPlaneEndpoint: `http://127.0.0.1:${address.port}` });
    const transport = controlPlaneFetch({ invoke } as unknown as DesktopAppServerController);
    const endpoint = `${DESKTOP_CLOUD_ORIGIN}/health`;
    const response = await transport(endpoint, { headers: { Authorization: "Bearer fixture" } });
    expect(await response.json()).toEqual({ method: "GET", path: "/health", authorization: null });
    await expect(transport(endpoint, { method: "POST" })).rejects.toThrow("Invalid Desktop control-plane resource.");
    await expect(transport(`${endpoint}/extra`)).rejects.toThrow("Invalid Desktop control-plane resource.");
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  }
});

it("rejects retired routing before a file operation can reach the default Computer", async () => {
  const invoke = vi.fn();
  const transport = controlPlaneFetch({ invoke } as unknown as DesktopAppServerController);
  await expect(transport(`${DESKTOP_CLOUD_ORIGIN}/v1/files/file-a`, {
    method: "DELETE", headers: { "x-talos-source-peer": "old-host" },
  })).rejects.toThrow("Unsupported Desktop routing header.");
  expect(invoke).not.toHaveBeenCalled();
});

it("reports the encoded bytes delivered through the fixed Desktop Server transport", async () => {
  let receivedBytes = 0;
  let receivedFile = "";
  let authorization: string | undefined;
  let targetComputer: string | string[] | undefined;
  let forbiddenHeader: string | string[] | undefined;
  async function handleRequest(request: IncomingMessage, response: ServerResponse) {
    const chunks: Buffer[] = [];
    for await (const chunk of request) {
      if (!(chunk instanceof Uint8Array)) throw new Error("Expected a binary request chunk.");
      chunks.push(Buffer.from(chunk));
    }
    const bytes = Buffer.concat(chunks);
    receivedBytes = bytes.byteLength;
    authorization = request.headers.authorization;
    targetComputer = request.headers["x-talos-computer"];
    forbiddenHeader = request.headers["x-untrusted-internal"];
    const form = await new Response(bytes, { headers: { "content-type": request.headers["content-type"]! } }).formData();
    receivedFile = await (form.get("file") as Blob).text();
    response.writeHead(200, { "content-type": "application/json" });
    response.end(JSON.stringify({ status: "success", data: { file: {} } }));
  }
  const server = createServer((request, response) => {
    void handleRequest(request, response).catch((error: Error) => response.destroy(error));
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    const address = server.address();
    if (!address || typeof address === "string") throw new Error("The local Server did not bind a TCP port.");
    const invoke = vi.fn().mockResolvedValue({ controlPlaneEndpoint: `http://127.0.0.1:${address.port}`, controlPlaneTrustedCaPem: null });
    const transport = controlPlaneFetch({ invoke } as unknown as DesktopAppServerController);
    const client = createBrowserTalosClient({ baseUrl: DESKTOP_CLOUD_ORIGIN,
      fetch: (input, init) => {
        const headers = new Headers(init?.headers);
        headers.set("x-untrusted-internal", "must-not-forward");
        return transport(input, { ...init, headers });
      }, getToken: () => "actor-token" }).forComputer("selected-computer");
    const progress: FileUploadProgress[] = [];

    await client.files.upload({ filename: "large.txt", scope: { type: "personal" }, tags: [], metadata: {} },
      new Blob(["upload".repeat(32_768)]), { onProgress: value => progress.push(value) });

    expect(receivedFile).toBe("upload".repeat(32_768));
    expect(authorization).toBe("Bearer actor-token");
    expect(targetComputer).toBe("selected-computer");
    expect(forbiddenHeader).toBeUndefined();
    expect(progress.length).toBeGreaterThan(2);
    expect(progress.at(-1)).toEqual({ loadedBytes: receivedBytes, totalBytes: receivedBytes });
    expect(invoke).toHaveBeenCalledWith("desktop/workerIdentity", null);
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  }
});
