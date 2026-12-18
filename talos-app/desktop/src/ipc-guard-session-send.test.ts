import { describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";
import { assertDesktopRendererInvoke, isDesktopRendererMethod } from "./ipc-guard";

const text = { type: "text", text: "Please review" } as const;
const forward = { type: "forward", turn: { sessionId: "source", turnId: "source-turn" }, messageId: "original-message" } as const;
const request = { sessionId: "target", clientRequestId: "request-1", input: text } satisfies AppProtocol.SessionSendRequest;
const invoke = (params: unknown) => assertDesktopRendererInvoke("session/send", params);

describe("desktop Session delivery boundary", () => {
  it("allows typed text and immutable forward references", () => {
    expect(isDesktopRendererMethod("session/send")).toBe(true);
    for (const input of [text, forward]) expect(() => invoke({ ...request, input })).not.toThrow();
  });

  it.each([
    null, [], {}, { ...request, clientRequestId: " " }, { ...request, sessionId: 3 },
    { ...request, input: { type: "text", text: " " } },
    { ...request, input: { type: "text", text: 3 } },
    { ...request, input: { type: "unknown", text: "hello" } },
    { ...request, input: { type: "forward", messageId: "message" } },
    { ...request, input: { ...forward, turn: { sessionId: "source", turnId: " " } } },
    { ...request, input: { ...forward, messageId: null } },
  ])("rejects malformed delivery envelopes: %j", params => {
    expect(() => invoke(params)).toThrow("Invalid desktop renderer params for method: session/send");
  });

  it("rejects forged attribution and unknown fields at each delivery boundary", () => {
    for (const key of ["userId", "actor", "triggerSource", "author", "deliveryId"]) {
      expect(() => invoke({ ...request, [key]: "forged" })).toThrow();
      expect(() => invoke({ ...request, input: { ...forward, [key]: "forged" } })).toThrow();
      expect(() => invoke({ ...request, input: { ...forward, turn: { ...forward.turn, [key]: "forged" } } })).toThrow();
    }
  });

  it("preserves omitted history defaults and accepts an explicit boolean opt-in", () => {
    expect(() => assertDesktopRendererInvoke("session/history", { sessionId: "target" })).not.toThrow();
    for (const params of [
      { sessionId: "target", includeDeliveryInput: true, sort: "desc", cursor: null, limit: 20 },
      { sessionId: "target", includeDeliveryInput: false, sort: null, cursor: null, limit: null },
    ] satisfies AppProtocol.SessionHistoryRequest[]) {
      expect(() => assertDesktopRendererInvoke("session/history", params)).not.toThrow();
    }
  });

  it.each([
    { includeDeliveryInput: "true" }, { includeDeliveryInput: 1 }, { includeDeliveryInput: null },
    { sort: "newest" }, { limit: -1 }, { limit: 1.5 }, { cursor: 1 }, { author: "forged" },
  ])("rejects invalid history options: %j", options => {
    expect(() => assertDesktopRendererInvoke("session/history", { sessionId: "target", ...options })).toThrow();
  });
});
