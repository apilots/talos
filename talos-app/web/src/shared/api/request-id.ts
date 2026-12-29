export function createClientRequestId() {
  return typeof globalThis.crypto?.randomUUID === "function"
    ? `req_${globalThis.crypto.randomUUID()}`
    : `req_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}
