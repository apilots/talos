import { describe, expect, it } from "vitest";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";

import {
  ElectronAppServerClient,
  getDesktopServerInfo,
  type DesktopRendererBridge,
  type DesktopTalosInvoke,
  type DesktopTalosMethod,
} from "./desktop";

describe("ElectronAppServerClient", () => {
  it("reuses the shared app-server client surface", async () => {
    const calls: Array<{ method: string; params: unknown }> = [];
    const invoke: DesktopTalosInvoke =  function <T>(
      method: DesktopTalosMethod,
      params: unknown,
    ): Promise<AppProtocol.ApiResponse<T>> {
      calls.push({ method, params });
      return Promise.resolve({ status: "success", data: { models: [{ id: "model-a", name: "Model A" }] } as T });
    };
    const bridge: DesktopRendererBridge = {
      invoke,
      onEvent: () => () => undefined,
      onSubscriptionTerminated: () => () => undefined,
    };
    const client = new ElectronAppServerClient(bridge);

    const models = await client.listModels();

    expect(models).toEqual({ models: [{ id: "model-a", name: "Model A" }] });
    expect(calls).toEqual([{ method: "model/list", params: {} }]);
  });

  it("subscribes to app-server events through the renderer bridge", () => {
    let subscribed = false;
    const invoke: DesktopTalosInvoke =  function <T>(): Promise<AppProtocol.ApiResponse<T>> {
      return Promise.resolve({ status: "success", data: undefined as T });
    };
    const bridge: DesktopRendererBridge = {
      invoke,
      onEvent: () => {
        subscribed = true;
        return () => {
          subscribed = false;
        };
      },
      onSubscriptionTerminated: () => () => undefined,
    };
    const client = new ElectronAppServerClient(bridge);

    const unsubscribe = client.onEvent(() => undefined);
    expect(subscribed).toBe(true);
    unsubscribe();
    expect(subscribed).toBe(false);
  });

  it("reads initialize server info through the desktop bridge", async () => {
    const bridge: DesktopRendererBridge = {
      connect:  () => Promise.resolve(({
        status: "success", data: {
        protocol_version: AppProtocol.PROTOCOL_VERSION,
        server_info: {
          name: "talos-app-server",
          version: "0.1.5",
          auth_enabled: false,
          cloud_auth_url: "http://127.0.0.1:8787", capabilities: { relay: true, sessionArtifacts: true, swarm: true },
        },
      } })),
      invoke:  function <T>(): Promise<AppProtocol.ApiResponse<T>> {
        return Promise.resolve({ status: "success", data: undefined as T });
      },
      onEvent: () => () => undefined,
      onSubscriptionTerminated: () => () => undefined,
    };

    await expect(getDesktopServerInfo(bridge)).resolves.toMatchObject({
      name: "talos-app-server",
          version: "0.1.5",
      auth_enabled: false,
      cloud_auth_url: "http://127.0.0.1:8787", capabilities: { relay: true, sessionArtifacts: true, swarm: true },
    });
  });

  it("publishes and lists artifacts through the desktop renderer bridge", async () => {
    const calls: Array<{ method: string; params: unknown }> = [];
    const published: AppProtocol.ArtifactPublishResponse = {
      status: "published",
      clientRequestId: "req_72",
      sessionId: "s7",
      artifactId: "art_5",
      revision: 1,
      fileId: "file9",
    };
    const listed: AppProtocol.ArtifactListResponse = {
      data: [],
      nextCursor: null,
    };
    const invoke: DesktopTalosInvoke = function <T>(
      method: DesktopTalosMethod,
      params: unknown,
    ): Promise<AppProtocol.ApiResponse<T>> {
      calls.push({ method, params });
      const data = method === "artifact/publish" ? published : listed;
      return Promise.resolve({ status: "success", data: data as T });
    };
    const client = new ElectronAppServerClient({
      invoke,
      onEvent: () => () => undefined,
      onSubscriptionTerminated: () => () => undefined,
    });
    const publishRequest: AppProtocol.ArtifactPublishRequest = {
      target: { kind: "talos", sessionId: "s7" },
      clientRequestId: "req_72",
      filename: "report.pdf",
      title: "Q4 Report",
      deliveryGroup: "batch-1",
    };

    await expect(client.artifacts.publish(publishRequest, new Uint8Array([97, 98]))).resolves.toEqual(published);
    await expect(client.artifacts.list({ sessionId: "s7", limit: 15 })).resolves.toEqual(listed);

    expect(calls).toEqual([
      { method: "artifact/publish", params: { request: publishRequest, dataBase64: "YWI=" } },
      { method: "artifact/list", params: { sessionId: "s7", limit: 15, withoutProject: false } },
    ]);
  });

  it.each([AppProtocol.ErrorCode.InternalError, AppProtocol.ErrorCode.InvalidRequest])(
    "reconstructs %s after structured clone without losing its reason", async (code) => {
      const apiError = { code, message: "The requested configuration cannot be loaded.", localization: null };
      const client = new ElectronAppServerClient({
        invoke:  () => Promise.resolve(structuredClone({ status: "error" as const, error: apiError })),
        onEvent: () => () => undefined,
        onSubscriptionTerminated: () => () => undefined,
      });
      await expect(client.listModels()).rejects.toEqual(new TalosApiError(apiError));
    },
  );
});
