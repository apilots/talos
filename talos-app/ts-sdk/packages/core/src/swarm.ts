import type * as AppProtocol from "./generated/app-protocol";
import type { GatewayRpcMethodMap } from "./generated/gateway-client";

type Method = Extract<keyof GatewayRpcMethodMap, `swarm/${string}`>;
type Call = <M extends Method>(method: M, params: GatewayRpcMethodMap[M]["params"]) => Promise<GatewayRpcMethodMap[M]["result"]>;

export function createSwarmClient(call: Call) {
  return {
    list: (request: AppProtocol.SwarmListRequest) => call("swarm/list", request),
    start: (request: AppProtocol.SwarmStartRequest) => call("swarm/start", request),
    get: (request: AppProtocol.SwarmGetRequest) => call("swarm/get", request),
    decide: (request: AppProtocol.SwarmDecideRequest) => call("swarm/decide", request),
    listBoard: (request: AppProtocol.SwarmBoardListRequest) => call("swarm/board/list", request),
  };
}
