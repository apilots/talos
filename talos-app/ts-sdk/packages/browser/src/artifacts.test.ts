import { afterEach, describe, expect, it, vi } from "vitest";

import { type AppProtocol, createBrowserTalosClient } from "./index";
import { installPendingXhr } from "./pending-xhr";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("Browser artifacts client", () => {
  const publishRequest: AppProtocol.ArtifactPublishRequest = {
    target: { kind: "talos", sessionId: "s7" },
    clientRequestId: "req_72",
    filename: "report.pdf",
    title: "Q4 Report",
    deliveryGroup: "batch-1",
  };
  const published: AppProtocol.ArtifactPublishResponse = {
    status: "published",
    clientRequestId: "req_72",
    sessionId: "s7",
    artifactId: "art_5",
    revision: 1,
    fileId: "file9",
  };

  it("publishes multipart artifacts and lists them over camelCase HTTP routes", async () => {
    const listed: AppProtocol.ArtifactListResponse = { data: [], nextCursor: null };
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ status: "success", data: published }))
      .mockResolvedValueOnce(Response.json({ status: "success", data: listed }));
    vi.stubGlobal("fetch", fetchMock);
    const client = createBrowserTalosClient({
      baseUrl: "http://localhost:8080",
      getToken: () => "user-token",
    });

    await expect(
      client.artifacts.publish(publishRequest, new Uint8Array([1, 2, 3])),
    ).resolves.toEqual(published);
    await expect(
      client.artifacts.list({ sessionId: "s7", withoutProject: false, limit: 20 }),
    ).resolves.toEqual(listed);

    const publishInit = fetchMock.mock.calls[0]?.[1];
    expect(fetchMock.mock.calls[0]?.[0]).toBe("http://localhost:8080/v1/artifacts");
    expect(publishInit?.method).toBe("POST");
    expect(publishInit?.body).toBeInstanceOf(FormData);
    expect(publishInit?.headers).not.toHaveProperty("Content-Type");
    expect(publishInit?.headers).toMatchObject({ Authorization: "Bearer user-token" });
    const form = publishInit?.body as FormData;
    expect(JSON.parse(await (form.get("metadata") as Blob).text())).toEqual(publishRequest);
    expect(new Uint8Array(await (form.get("file") as Blob).arrayBuffer())).toEqual(new Uint8Array([1, 2, 3]));

    expect(fetchMock.mock.calls[1]?.[0]).toBe(
      "http://localhost:8080/v1/artifacts?sessionId=s7&withoutProject=false&limit=20",
    );
    expect(fetchMock.mock.calls[1]?.[1]?.headers).toMatchObject({
      Authorization: "Bearer user-token",
    });
  });

  it("preserves multipart artifact payload and progress across Browser XHR admission", async () => {
    const baseUrl = "http://localhost:8080";
    const xhr = installPendingXhr();
    const bootstrap = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ status: "success", data: { user: { user_id: "account-a" } } }));
    vi.stubGlobal("fetch", bootstrap);
    const client = createBrowserTalosClient({
      baseUrl,
      getToken: () => "session-token",
      getUserId: () => "account-a",
    });
    const onProgress = vi.fn();

    const publish = client.artifacts.publish(publishRequest, new Uint8Array([1, 2, 3]), { onProgress });
    const originalBody = xhr.body;
    xhr.finishWith(401, "");
    await vi.waitFor(() => expect(xhr.open).toHaveBeenCalledTimes(2));
    expect(xhr.open).toHaveBeenLastCalledWith("POST", baseUrl + "/v1/artifacts");
    expect(xhr.body).toBe(originalBody);
    expect(bootstrap.mock.calls[0]?.[0]).toBe(baseUrl + "/v1/user");
    xhr.emitProgress(3, 3);
    xhr.finishWith(200, JSON.stringify({ status: "success", data: published }));

    await expect(publish).resolves.toEqual(published);
    expect(onProgress).toHaveBeenCalledWith({ loadedBytes: 3, totalBytes: 3 });
  });
});
