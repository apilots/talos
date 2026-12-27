import { expect, it, vi } from "vitest";
import type { AppProtocol } from "@talos/sdk-browser";
import { gatewaySwarmSource } from "./gateway";

const list = vi.hoisted(() => vi.fn<() => Promise<AppProtocol.SwarmListResponse>>());
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({ swarm: { list } }) }));

it("keeps completed and failed plans confirmed after reservations are released", async () => {
  const statuses: AppProtocol.SwarmTaskStatus[] = ["pendingConfirmation", "active", "completed", "failed", "cancelled"];
  list.mockResolvedValue({
    enabled: true,
    tasks: statuses.map(status => ({
      taskId: status, status, objective: "Audit docs", latestSeq: 0,
      revision: { objectiveRevision: 1, planRevision: 1 },
      plan: { members: [], successCriteria: [], costWarning: "" },
      reservations: [], progress: [],
    })),
  });
  const source = gatewaySwarmSource("computer", "session");
  const { swarms } = await source.list({ coordinatorSessionId: "session" });
  expect(swarms.filter(task => task.planConfirmed).map(task => task.status)).toEqual(["active", "completed", "failed"]);
});
