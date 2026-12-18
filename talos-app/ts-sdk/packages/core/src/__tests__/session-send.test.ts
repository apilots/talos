import { describe, expect, it, vi } from "vitest";
import { AppServerClient } from "../app-server";
import { TalosClient } from "../client";
import type { HttpAdapter, HttpRequestOptions } from "../adapters";
import type { AppServerTransport } from "../app-server";
import type { SessionHistoryRequest, SessionSendRequest, SessionSendResponse } from "../types";

describe("Session delivery clients", () => {
  it.each<SessionSendRequest>([
    { clientRequestId: "text-1", sessionId: "target /", input: { type: "text", text: "Review this" } },
    { clientRequestId: "forward-1", sessionId: "target /", input: { type: "forward", turn: { sessionId: "source", turnId: "turn" }, messageId: "original-message" } },
  ])("routes $input.type through HTTP and RPC and preserves the receipt", async (params) => {
    const receipt: SessionSendResponse = {
      deliveryId: "delivery", messageId: "original-message",
      status: { type: "admitted", turn: { sessionId: params.sessionId, turnId: "delivered-turn" } },
    };
    const httpRequest = vi.fn<(url: string, options?: HttpRequestOptions) => Promise<unknown>>().mockResolvedValue(receipt);
    const rpcRequest = vi.fn().mockResolvedValue(receipt);
    const http = new TalosClient({ request: httpRequest as HttpAdapter["request"] }, { stream: vi.fn() }, "http://localhost");
    const rpc = new AppServerClient({ request: rpcRequest as AppServerTransport["request"], onEvent: () => () => undefined });
    expect(await http.sessions.send(params)).toEqual(receipt);
    expect(await rpc.sessions.send(params)).toEqual(receipt);
    expect(httpRequest.mock.calls[0]?.[0]).toBe("http://localhost/v1/sessions/target%20%2F/send");
    expect(JSON.parse(httpRequest.mock.calls[0]?.[1]?.body as string)).toEqual(params);
    expect(rpcRequest).toHaveBeenCalledWith("session/send", params);
  });
});

it("opts in to delivery history attribution across HTTP and RPC", async () => {
  const params: SessionHistoryRequest = { sessionId: "target", cursor: null, limit: null, includeDeliveryInput: true };
  const request = vi.fn<(url: string, options?: HttpRequestOptions) => Promise<unknown>>().mockResolvedValue({ data: [] });
  const http = new TalosClient({ request: request as HttpAdapter["request"] }, { stream: vi.fn() }, "http://localhost");
  const rpcRequest = vi.fn().mockResolvedValue({ data: [] });
  const rpc = new AppServerClient({ request: rpcRequest as AppServerTransport["request"], onEvent: () => () => undefined });
  await http.sessions.history(params);
  await rpc.sessions.history(params);
  expect(request.mock.calls[0]?.[0]).toBe("http://localhost/v1/sessions/target/history?includeDeliveryInput=true");
  expect(rpcRequest).toHaveBeenCalledWith("session/history", params);
});
