import { describe, expect, it, vi } from "vitest";

import type { HttpAdapter, StreamAdapter } from "../adapters";
import { TalosClient } from "../client";

describe("TalosClient profile", () => {
  it("reads Profile through the SDK resource API", async () => {
    const request = vi.fn().mockResolvedValue({});
    const http: HttpAdapter = { request };
    const streamAdapter: StreamAdapter = {
      stream: vi.fn().mockResolvedValue(undefined),
    };
    const client = new TalosClient(http, streamAdapter, "http://localhost:8080/");

    await client.profile.read();

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/profile");
  });

  it("preserves an explicit Computer in the HTTP query", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const stream = vi.fn<StreamAdapter["stream"]>().mockResolvedValue(undefined);
    const client = new TalosClient({ request }, { stream }, "http://localhost:8080/");

    await client.profile.read({ nodeId: "computer-b" });

    expect(request).toHaveBeenCalledWith("http://localhost:8080/v1/profile?nodeId=computer-b");
  });

  it("keeps scoped and explicit Computer identities available to server validation", async () => {
    const request = vi.fn<HttpAdapter["request"]>().mockResolvedValue({});
    const stream = vi.fn<StreamAdapter["stream"]>().mockResolvedValue(undefined);
    const client = new TalosClient({ request }, { stream }, "http://localhost:8080/").forComputer("computer-a");

    await client.profile.read();
    await client.profile.read({ nodeId: "computer-b" });

    expect(request.mock.calls).toEqual([
      ["http://localhost:8080/v1/profile?nodeId=computer-a", { headers: { "x-talos-computer": "computer-a" } }],
      ["http://localhost:8080/v1/profile?nodeId=computer-b", { headers: { "x-talos-computer": "computer-a" } }],
    ]);
  });

});
