import { expect, it, vi } from "vitest";
import { TalosClient } from "../client";

it("routes Swarm owner requests to the selected Computer through the application gateway", async () => {
  const request = vi.fn().mockResolvedValue({ enabled: true, tasks: [] });
  const client = new TalosClient({ request }, { stream: vi.fn() }, "https://localhost:8080");
  const sessionId = "source";
  await client.swarm.list({ sessionId });
  const params = { sessionId, objective: "Review docs", clientRequestId: "start" };
  await client.forComputer("computer-1").swarm.start(params);
  expect(request).toHaveBeenNthCalledWith(1, "https://localhost:8080/v1/app/request", {
    method: "POST",
    body: JSON.stringify({ method: "swarm/list", params: { sessionId } }),
  });
  expect(request).toHaveBeenNthCalledWith(2, "https://localhost:8080/v1/app/request", {
    method: "POST",
    headers: { "x-talos-computer": "computer-1" },
    body: JSON.stringify({ method: "swarm/start", params }),
  });
});
