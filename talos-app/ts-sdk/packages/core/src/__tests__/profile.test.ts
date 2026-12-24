import { describe, expect, it, vi } from "vitest";

import type { HttpAdapter, StreamAdapter } from "../adapters";
import { TalosClient } from "../client";

describe("TalosClient profile", () => {
  function fixture() {
    const request = vi.fn().mockResolvedValue({});
    const http: HttpAdapter = { request };
    const streamAdapter: StreamAdapter = {
      stream: vi.fn().mockResolvedValue(undefined),
    };
    return { request, client: new TalosClient(http, streamAdapter, "http://localhost:8080/") };
  }

  it("reads Profile through the SDK resource API", async () => {
    const { client, request } = fixture();
    await client.profile.read();

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/profile");
  });

  it("preserves an explicit Computer in the HTTP query", async () => {
    const { client, request } = fixture();
    await client.profile.read({ nodeId: "computer-b" });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/profile?nodeId=computer-b");
  });

  it("keeps scoped and explicit Computer identities available to server validation", async () => {
    const { client: root, request } = fixture();
    const client = root.forComputer("computer-a");
    await client.profile.read();
    await client.profile.read({ nodeId: "computer-b" });

    expect(request.mock.calls).toEqual([
      ["http://localhost:8080/v1/profile?nodeId=computer-a", { headers: { "x-talos-computer": "computer-a" } }],
      ["http://localhost:8080/v1/profile?nodeId=computer-b", { headers: { "x-talos-computer": "computer-a" } }],
    ]);
  });
});
