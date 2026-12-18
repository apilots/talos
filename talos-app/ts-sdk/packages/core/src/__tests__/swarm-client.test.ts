import { describe, expect, it, vi } from "vitest";
import { AppServerClient } from "../app-server";
import { TalosClient } from "../client";

const startReq = {
  coordinatorSessionId: "s1",
  clientRequestId: "req-1",
  title: "Wave 3A",
  objective: "Ship swarm RPCs",
  maxConcurrency: 4,
};
const confirmReq = { coordinatorSessionId: "s1", swarmId: "sw-1" };
const listReq = { coordinatorSessionId: "s1" };
const getReq = { coordinatorSessionId: "s1", swarmId: "sw-1" };
const boardReq = { coordinatorSessionId: "s1", swarmId: "sw-1", afterSeq: 0, limit: 20 };
const messageReq = { coordinatorSessionId: "s1", swarmId: "sw-1", memberName: "verifier", message: "Please re-check." };
const modelReq = {
  coordinatorSessionId: "s1",
  swarmId: "sw-1",
  memberName: "verifier",
  modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: null },
};
const cancelReq = { coordinatorSessionId: "s1", swarmId: "sw-1", reason: "Done testing" };
const resumeReq = { coordinatorSessionId: "s1", swarmId: "sw-1", objective: "Follow up on Wave 5A" };

describe("swarm public clients", () => {
  it("maps HTTP and AppServer transports to all 9 typed swarm operations", async () => {
    const request = vi.fn<(url: string, options?: import("../adapters").HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({});
    const http = new TalosClient({ request: request as import("../adapters").HttpAdapter["request"] }, { stream: vi.fn() }, "http://localhost");
    const rpc = new AppServerClient({ request: request as import("../app-server").AppServerTransport["request"], onEvent: () => () => undefined });
    const expectedBodies = [startReq, confirmReq, listReq, getReq, boardReq, messageReq, modelReq, cancelReq, resumeReq];
    for (const client of [http, rpc]) {
      await client.swarms.start(startReq);
      await client.swarms.confirm(confirmReq);
      await client.swarms.list(listReq);
      await client.swarms.get(getReq);
      await client.swarms.listBoard(boardReq);
      await client.swarms.messageMember(messageReq);
      await client.swarms.switchMemberModel(modelReq);
      await client.swarms.cancel(cancelReq);
      await client.swarms.resume(resumeReq);
    }
    expect(request.mock.calls.slice(0, 9).map(([url, options]) => [url, JSON.parse(typeof options?.body === "string" ? options.body : "") as unknown])).toEqual(
      [
        "swarm/start",
        "swarm/confirm",
        "swarm/list",
        "swarm/get",
        "swarm/board/list",
        "swarm/message-member",
        "swarm/member/model",
        "swarm/cancel",
        "swarm/resume",
      ].map((path, index) => [`http://localhost/v1/${path}`, expectedBodies[index]]),
    );
    expect(request.mock.calls.slice(9)).toEqual(
      [
        "swarm/start",
        "swarm/confirm",
        "swarm/list",
        "swarm/get",
        "swarm/board/list",
        "swarm/messageMember",
        "swarm/member/model",
        "swarm/cancel",
        "swarm/resume",
      ].map((method, index) => [method, expectedBodies[index]]),
    );
  });
});
