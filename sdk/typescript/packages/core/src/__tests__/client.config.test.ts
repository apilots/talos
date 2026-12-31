import { createHttpClient } from "./http-client.fixture";
import { describe, expect, it, vi } from "vitest";


describe("TalosClient config routes", () => {
  it("reads and writes shared config through the config route", async () => {
    const request = vi.fn().mockResolvedValue({ type: "webSearch", config: {} });
    const client = createHttpClient(request, "http://localhost:8080/");
    const config = { type: "webSearch", value: {} } as never;

    await client.config.get("webSearch");
    await client.config.update(config);

    expect(request).toHaveBeenNthCalledWith(1, "http://localhost:8080/v1/config/webSearch");
    expect(request).toHaveBeenNthCalledWith(2, "http://localhost:8080/v1/config", {
      method: "PUT",
      body: JSON.stringify(config),
    });
  });
});
