import { expect, it, vi } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";

import { StdioAppServerClient } from "./stdio";

it("publishes and lists artifacts through the stdio RPC", async () => {
  const client = new StdioAppServerClient({});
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
  const request = vi
    .spyOn(client.transport, "request")
    .mockResolvedValueOnce(published)
    .mockResolvedValueOnce(listed);
  const publishRequest: AppProtocol.ArtifactPublishRequest = {
    target: { kind: "talos", sessionId: "s7" },
    clientRequestId: "req_72",
    filename: "report.pdf",
    title: "Q4 Report",
    deliveryGroup: "batch-1",
  };

  await expect(client.artifacts.publish(publishRequest, new Uint8Array([97, 98]))).resolves.toEqual(published);
  await expect(client.artifacts.list({ withoutProject: true, limit: 5 })).resolves.toEqual(listed);

  expect(request).toHaveBeenNthCalledWith(1, "artifact/publish", {
    request: publishRequest,
    dataBase64: "YWI=",
  });
  expect(request).toHaveBeenNthCalledWith(2, "artifact/list", {
    withoutProject: true,
    limit: 5,
  });
});
