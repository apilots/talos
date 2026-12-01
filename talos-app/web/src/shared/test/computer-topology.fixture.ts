import type { AppProtocol } from "@talos/sdk-core";

export const topologyNodes: AppProtocol.NodeInfo[] = [
  ["manager-a", "Studio", true],
  ["worker-b", "Build Worker", false],
].map(([id, name, available]) => ({
  nodeId: String(id),
  displayName: String(name),
  available: Boolean(available),
  mode: "remote",
  endpoint: null,
  status: "enabled",
  health: "healthy",
  leaseExpiresAt: null,
  lastHeartbeatAt: null,
  createdAt: 1,
  updatedAt: 1,
  ownerUserId: "alice",
  credentialExpiresAt: null,
  systemInfo: null,
}));
