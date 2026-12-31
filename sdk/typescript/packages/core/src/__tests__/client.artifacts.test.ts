import { describe, expect, it, vi } from "vitest";

import { TalosClient } from "../client";
import type {
  ArtifactListResponse,
  ArtifactPublishRequest,
  ArtifactPublishResponse,
} from "../types";

describe("TalosClient artifacts", () => {
  it("maps artifact publish and list to multipart POST and camelCase GET routes", async () => {
    const published: ArtifactPublishResponse = {
      status: "published",
      clientRequestId: "req_72",
      sessionId: "s7",
      artifactId: "art_5",
      revision: 1,
      fileId: "file9",
    };
    const listed: ArtifactListResponse = {
      data: [],
      nextCursor: null,
    };
    const request = vi
      .fn()
      .mockResolvedValueOnce(published)
      .mockResolvedValueOnce(published)
      .mockResolvedValueOnce(listed)
      .mockResolvedValueOnce(listed)
      .mockResolvedValueOnce(listed);
    const client = new TalosClient(
      { request },
      { stream: vi.fn().mockResolvedValue(undefined) },
      "http://localhost:8080",
    );

    const talosRequest: ArtifactPublishRequest = {
      target: { kind: "talos", sessionId: "s7" },
      clientRequestId: "req_72",
      filename: "report.pdf",
      title: "Q4 Report",
      deliveryGroup: "batch-1",
    };
    const acpRequest: ArtifactPublishRequest = {
      target: { kind: "acp", nativeSessionId: "native7", providerId: "codex" },
      clientRequestId: "req_73",
      filename: "chart.png",
      title: "Chart",
      deliveryGroup: "batch-1",
    };
    const publishController = new AbortController();
    const listController = new AbortController();
    const onProgress = vi.fn();

    await expect(
      client.artifacts.publish(talosRequest, new Uint8Array([1, 2, 3]), {
        signal: publishController.signal,
        onProgress,
      }),
    ).resolves.toEqual(published);
    await expect(
      client.artifacts.publish(acpRequest, new Blob(["png-bytes"])),
    ).resolves.toEqual(published);
    await expect(client.artifacts.list()).resolves.toEqual(listed);
    await expect(
      client.artifacts.list(
        {
          sessionId: "s7",
          fileId: "file-9",
          projectId: "proj-1",
          cursor: "cursor-1",
          limit: 20,
        },
        { signal: listController.signal },
      ),
    ).resolves.toEqual(listed);
    await expect(
      client.artifacts.list({ withoutProject: true, limit: 10 }),
    ).resolves.toEqual(listed);

    const firstOptions = request.mock.calls[0]?.[1] as {
      method: string;
      body: FormData;
      signal: AbortSignal;
      onUploadProgress: typeof onProgress;
    };
    expect(request.mock.calls[0]?.[0]).toBe("http://localhost:8080/v1/artifacts");
    expect(firstOptions.method).toBe("POST");
    expect(firstOptions.body).toBeInstanceOf(FormData);
    expect(JSON.parse(await (firstOptions.body.get("metadata") as Blob).text())).toEqual(talosRequest);
    const firstFile = firstOptions.body.get("file") as File;
    expect(firstFile).toBeInstanceOf(Blob);
    expect(firstFile.name).toBe("report.pdf");
    expect(new Uint8Array(await firstFile.arrayBuffer())).toEqual(new Uint8Array([1, 2, 3]));
    expect(firstOptions.signal).toBe(publishController.signal);
    expect(firstOptions.onUploadProgress).toBe(onProgress);

    const secondOptions = request.mock.calls[1]?.[1] as { method: string; body: FormData };
    expect(request.mock.calls[1]?.[0]).toBe("http://localhost:8080/v1/artifacts");
    expect(secondOptions.method).toBe("POST");
    expect(JSON.parse(await (secondOptions.body.get("metadata") as Blob).text())).toEqual(acpRequest);
    expect(await (secondOptions.body.get("file") as Blob).text()).toBe("png-bytes");

    expect(request).toHaveBeenNthCalledWith(3, "http://localhost:8080/v1/artifacts");
    expect(request).toHaveBeenNthCalledWith(
      4,
      "http://localhost:8080/v1/artifacts?fileId=file-9&sessionId=s7&projectId=proj-1&cursor=cursor-1&limit=20",
      { signal: listController.signal },
    );
    expect(request).toHaveBeenNthCalledWith(
      5,
      "http://localhost:8080/v1/artifacts?withoutProject=true&limit=10",
    );
  });

  it("propagates selected computer routing and reads the sessionArtifacts capability", async () => {
    const request = vi
      .fn()
      .mockResolvedValueOnce({ relay: true, sessionArtifacts: false })
      .mockResolvedValueOnce({ relay: false, sessionArtifacts: true })
      .mockResolvedValueOnce({ data: [], nextCursor: null });
    const client = new TalosClient(
      { request },
      { stream: vi.fn().mockResolvedValue(undefined) },
      "http://localhost:8080",
    );

    await expect(client.capabilities.read()).resolves.toEqual({
      relay: true,
      sessionArtifacts: false,
    });
    await expect(client.capabilities.read()).resolves.toEqual({
      relay: false,
      sessionArtifacts: true,
    });
    await client.forComputer("comp-1").artifacts.list({ sessionId: "s7" });

    expect(request).toHaveBeenNthCalledWith(
      3,
      "http://localhost:8080/v1/artifacts?sessionId=s7",
      { headers: { "x-talos-computer": "comp-1" } },
    );
  });
});
