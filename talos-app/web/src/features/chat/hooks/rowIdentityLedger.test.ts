import { describe, expect, it } from "vitest";

import {
  bindSubmissionAck,
  createRowIdentityLedger,
  observeMessageIdentity,
  registerLocalSubmission,
  resolveRowKey,
} from "./rowIdentityLedger";

describe("rowIdentityLedger — unified row identity mapping", () => {
  it("preserves one stable rowKey across ACK-before-event -> messageStarted -> history", () => {
    let ledger = createRowIdentityLedger();

    const sub = registerLocalSubmission(ledger, {
      clientMessageId: "client-1",
      clientRequestId: "req-1",
      visible: true,
    });
    ledger = sub.ledger;
    expect(sub.entry.rowKey).toBe("client-1");

    const acked = bindSubmissionAck(ledger, {
      clientMessageId: "client-1",
      clientRequestId: "req-1",
      messageId: "msg-server-1",
      turnId: "turn-1",
    });
    ledger = acked.ledger;
    expect(acked.entry?.rowKey).toBe("client-1");

    const started = observeMessageIdentity(ledger, {
      messageId: "msg-server-1",
      turnId: "turn-1",
      visible: true,
    });
    ledger = started.ledger;
    expect(started.entry.rowKey).toBe("client-1");

    const historical = observeMessageIdentity(ledger, {
      messageId: "msg-server-1",
      turnId: "turn-1",
    });
    ledger = historical.ledger;
    expect(historical.entry.rowKey).toBe("client-1");
    expect(resolveRowKey(ledger, { messageId: "msg-server-1", fallbackId: "user-turn-1-msg-server-1" })).toBe("client-1");
    expect(Object.keys(ledger.byRowKey)).toEqual(["client-1"]);
  });

  it("preserves one stable rowKey in event-before-ACK order without changing the visible key", () => {
    let ledger = registerLocalSubmission(createRowIdentityLedger(), {
      clientMessageId: "client-1",
      clientRequestId: "req-1",
      visible: false,
    }).ledger;

    const started = observeMessageIdentity(ledger, {
      messageId: "msg-server-1",
      turnId: "turn-1",
      visible: true,
    });
    ledger = started.ledger;
    const visibleKey = started.entry.rowKey;
    expect(visibleKey).toBe("user-turn-1-msg-server-1");

    const acked = bindSubmissionAck(ledger, {
      clientMessageId: "client-1",
      clientRequestId: "req-1",
      messageId: "msg-server-1",
      turnId: "turn-1",
    });
    ledger = acked.ledger;
    expect(acked.entry?.rowKey).toBe(visibleKey);
    expect(resolveRowKey(ledger, { clientMessageId: "client-1", fallbackId: "x" })).toBe(visibleKey);
    expect(resolveRowKey(ledger, { clientRequestId: "req-1", fallbackId: "x" })).toBe(visibleKey);
    expect(resolveRowKey(ledger, { messageId: "msg-server-1", fallbackId: "x" })).toBe(visibleKey);
    expect(Object.keys(ledger.byRowKey)).toEqual([visibleKey]);
  });

  it("preserves the same rowKey across retries and keeps lost ACKs unresolved", () => {
    let ledger = registerLocalSubmission(createRowIdentityLedger(), {
      clientMessageId: "client-retry",
      clientRequestId: "req-retry",
      visible: true,
    }).ledger;

    const lost = bindSubmissionAck(ledger, {
      clientMessageId: "client-retry",
      clientRequestId: "req-retry",
      messageId: null,
    });
    ledger = lost.ledger;
    expect(lost.entry?.messageId).toBeUndefined();

    const retried = registerLocalSubmission(ledger, {
      clientMessageId: "client-retry",
      clientRequestId: "req-retry",
      visible: true,
    });
    ledger = retried.ledger;
    expect(retried.entry.rowKey).toBe("client-retry");

    const acked = bindSubmissionAck(ledger, {
      clientMessageId: "client-retry",
      clientRequestId: "req-retry",
      messageId: "msg-retry-2",
      turnId: "turn-2",
    });
    ledger = acked.ledger;
    expect(acked.entry?.rowKey).toBe("client-retry");
    expect(resolveRowKey(ledger, { messageId: "msg-retry-2", fallbackId: "fallback" })).toBe("client-retry");

    const steer = registerLocalSubmission(ledger, {
      clientMessageId: "client-steer-2",
      clientRequestId: "req-steer-2",
      visible: true,
    });
    expect(steer.entry.rowKey).toBe("client-steer-2");
    expect(steer.entry.rowKey).not.toBe("client-retry");
  });
});
