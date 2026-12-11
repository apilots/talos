export const avatarShapes = [
  { id: "orbit", name: "Orbit", path: "M24 4a20 20 0 1 1 0 40 20 20 0 0 1 0-40Z" },
  { id: "clover", name: "Clover", path: "M24 9C39-2 51 17 39 26c8 15-13 25-21 13C1 43-4 20 11 17 9 6 18 3 24 9Z" },
  { id: "kite", name: "Kite", path: "M20 5q4-4 8 0l15 15q4 4 0 8L28 43q-4 4-8 0L5 28q-4-4 0-8Z" },
  { id: "hex", name: "Hex", path: "M15 5h18l13 19-13 19H15L2 24Z" },
  { id: "capsule", name: "Capsule", path: "M18 5h12a12 12 0 0 1 12 12v14a12 12 0 0 1-12 12H18A12 12 0 0 1 6 31V17A12 12 0 0 1 18 5Z" },
  { id: "pebble", name: "Pebble", path: "M23 3C39 1 47 13 44 28s-16 20-29 14S0 26 5 15 14 4 23 3Z" },
  { id: "arch", name: "Arch", path: "M5 25a19 19 0 0 1 38 0v12q0 6-6 6H11q-6 0-6-6Z" },
  { id: "petal", name: "Petal", path: "M24 4c7 0 7 9 12 11s10 1 10 8-8 8-11 13-4 10-11 10-8-8-13-11S2 31 2 24s8-8 11-13 4-7 11-7Z" },
  { id: "frame", name: "Frame", path: "M13 5h22q8 0 8 8v22q0 8-8 8H13q-8 0-8-8V13q0-8 8-8Z" },
  { id: "wedge", name: "Wedge", path: "M18 5q6-4 11 2l15 24q4 8-5 10L12 44q-9 1-8-8l5-23q2-7 9-8Z" },
] as const;

export const avatarColors = ["ink", "sand", "orange", "coral", "red", "pink", "lilac", "blue", "cyan", "mint", "olive", "slate"] as const;

export type AgentAvatarValue = AppProtocol.AgentAvatar;

export const defaultAgentAvatar = { type: "preset", shape: "orbit", color: "ink" } as const satisfies AgentAvatarValue;
import type { AppProtocol } from "@talos/sdk-core";
