import type { AppProtocol } from "@talos/sdk-core";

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
  { id: "ghost", name: "Ghost", path: "M4 35C6 27 5 20 7 15C12 -1 35 -1 41 15C43 21 42 26 44 35C46 44 40 46 35 43Q31 40 28 43Q24 46.5 20 43Q17 40 13 43C8 46 2 44 4 35Z" },
  { id: "cloud", name: "Cloud", path: "M12 40C1 39 -2 26 6 19Q7 17 7 15C9 7 17 3 23 7Q24 8 26 7C34 4 41 10 41 16Q41 18 43 19C50 26 46 38 37 39Q35 39 33 41Q25 47 16 41Q15 40 12 40Z" },
  { id: "octo", name: "Octopus", path: "M7 24C3 -4 45 -4 41 24C40 29 48 31 46 37Q45 42 39 39Q35 37 33 41Q31 46 26 43Q24 41 22 43Q17 46 15 41Q13 37 9 39Q3 42 2 37C0 31 8 29 7 24Z" },
  { id: "star", name: "Star", path: "M18 9Q24 -4 30 9Q32 15 39 15C48 16 48 23 41 28Q36 31 38 38C40 47 32 46 27 42Q24 40 21 42C16 46 8 47 10 38Q12 31 7 28C0 23 0 16 9 15Q16 15 18 9Z" },
  { id: "screen", name: "Screen", path: "M24 5C40 5 44 8 44 24C44 40 40 43 24 43C8 43 4 40 4 24C4 8 8 5 24 5Z" },
  { id: "pentagon", name: "Pentagon", path: "M20 5Q24 2 28 5L42 16Q45 18 44 22L38 40Q37 43 33 43H15Q11 43 10 40L4 22Q3 18 6 16Z" },
  { id: "drop", name: "Droplet", path: "M23 4C38 0 50 18 40 32C32 44 13 49 6 35C-1 21 7 9 23 4Z" },
  { id: "triangle", name: "Triangle", path: "M18 9Q24 -2 30 9Q40 22 44 34Q47 42 37 43Q24 45 11 43Q1 42 4 34Q8 22 18 9Z" },
  { id: "soft", name: "Soft square", path: "M5 24C4 10 8 4 24 4C40 4 44 10 43 24C44 39 40 44 24 44C8 44 4 39 5 24Z" },
  { id: "heart", name: "Heart", path: "M24 44C19 43 2 29 3 16C4 4 17 2 24 11C31 2 44 4 45 16C46 29 29 43 24 44Z" },
] as const;

export type AgentAvatarValue = AppProtocol.AgentAvatar;

export const defaultAgentAvatar = { type: "preset", shape: "orbit", color: "ink" } as const satisfies AgentAvatarValue;

export type Preset = Extract<AgentAvatarValue, { type: "preset" }>;
export const characterShapes = [
  "talosCat", "talosClassic", "forestCourier", "skyPilot", "lightKeeper",
  "potSprout", "luckyCat", "trailTanuki", "lionDance", "redPanda",
] as const satisfies readonly Preset["shape"][];
export type CharacterShape = typeof characterShapes[number];
export type BodyShape = Exclude<Preset["shape"], CharacterShape>;
export function isCharacter(shape?: Preset["shape"]): shape is CharacterShape {
  return characterShapes.some(character => character === shape);
}
export type Material = NonNullable<Preset["material"]>;

export const avatarMaterials = ["flat", "sticker", "matrix", "plush", "jelly"] as const satisfies readonly Material[];
export const avatarPalette = {
  ink: "#21212b", sand: "#ffa51d", orange: "#ff7209", coral: "#fc7958", red: "#ff3047", pink: "#f93093",
  lilac: "#955bff", blue: "#2087ff", cyan: "#13b8d1", mint: "#39e1cc", olive: "#78a447", slate: "#687989",
} satisfies Record<Preset["color"], string>;

export const avatarColors = Object.keys(avatarPalette) as Preset["color"][];

export const featuredAvatars = [
  { shape: "cloud", color: "blue", material: "flat" },
  { shape: "ghost", color: "lilac", material: "sticker" },
  { shape: "screen", color: "mint", material: "matrix" },
  { shape: "octo", color: "orange", material: "plush" },
  { shape: "star", color: "sand", material: "jelly" },
] satisfies Omit<Preset, "type">[];
