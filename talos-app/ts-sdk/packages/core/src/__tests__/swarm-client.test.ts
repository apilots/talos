import { describe, expect, it, vi } from "vitest";
import { AppServerClient } from "../app-server";
import { TalosClient } from "../client";
import { TalosApiError } from "../adapters";
import { ErrorCode } from "../generated/app-protocol";

const startReq = {
  coordinatorSessionId: "s1",
  clientRequestId: "req-1",
  title: "Wave 3A",
  objective: "Ship swarm RPCs",
  maxConcurrency: 4,
};
const confirmReq = { swarmId: "sw-1" };
const listReq = { coordinatorSessionId: "s1" };
const getReq = { swarmId: "sw-1" };
const boardReq = { swarmId: "sw-1", afterSeq: 0, limit: 20 };
const messageReq = { swarmId: "sw-1", memberName: "verifier", message: "Please re-check." };
const modelReq = {
  swarmId: "sw-1",
  memberName: "verifier",
  modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: null },
};
const cancelReq = { swarmId: "sw-1", reason: "Done testing" };
const resumeReq = { swarmId: "sw-1", objective: "Follow up on Wave 5A" };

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

  it("preserves typed API errors from swarm RPCs", async () => {
    const error = new TalosApiError({ code: ErrorCode.Conflict, message: "Swarm not confirmed", localization: null });
    const request = vi.fn().mockRejectedValue(error);
    const client = new TalosClient({ request: request as import("../adapters").HttpAdapter["request"] }, { stream: vi.fn() }, "http://localhost");
    await expect(client.swarms.confirm(confirmReq)).rejects.toBe(error);
  });
});
