import type { HttpAdapter } from "../adapters";
import { TalosClient } from "../client";

export function createHttpClient(
  request: (...args: Parameters<HttpAdapter["request"]>) => Promise<unknown>,
  baseUrl = "http://localhost:8080",
) {
  return new TalosClient({ request: request as HttpAdapter["request"] }, {
    stream: () => Promise.resolve(),
  }, baseUrl);
}
