// Bundled relative to Web's agents folder by generate.mjs. No browser runtime ships in the app.
import { avatarColors, avatarShapes, avatarPalette, avatarMaterials, characterShapes, featuredAvatars } from "./avatar-options";
import { avatarFaces, avatarGestures, paintAvatar, pose, transition, type Action, type Motion, type Pose } from "./avatar-motion";
import { mix, rgb, texture, tint } from "./avatar-materials";
import { storyImage } from "./avatar-story";
import { activityStatuses } from "./agent-status";

declare const durations: Record<Action, number>;
const atlases: Record<string, string> = {};
const tracks: Record<string, number[][]> = {};
const faces = [...avatarFaces, "joy", "wink", "blink"] as const;
const fps = 15;
const canvas = (width: number, height = width) => {
  const tile = document.createElement("canvas");
  tile.width = width;
  tile.height = height;
  return tile.getContext("2d", { willReadFrequently: true })!;
};

function atlas(name: string, size: number, draw: (ctx: CanvasRenderingContext2D, index: number) => void) {
  const sheet = canvas(size * 4, size * 3);
  for (let i = 0; i < 12; i++) {
    const tile = canvas(size);
    draw(tile, i);
    sheet.drawImage(tile.canvas, size * (i % 4), size * Math.floor(i / 4));
  }
  atlases[name] = sheet.canvas.toDataURL("image/webp", 0.88).split(",")[1];
}

function ink(material: string, color: string) {
  const [r, g, b] = rgb(color);
  switch (material) {
    case "sticker": return "#1d1437";
    case "matrix": return "#" + tint(color, 0.4).match(/\d+/g)!.map(c => (+c).toString(16).padStart(2, "0")).join("");
    case "jelly": return r + g + b < 275 ? "#ffffff" : "#4b201b";
    default: return r * 0.21 + g * 0.72 + b * 0.07 > 185 ? "#211935" : "#ffffff";
  }
}

// Flatten the two quadratic eye paths in Web's small-icon pose to a 100-unit canvas.
function frame(p: Pose, faceIndex: number, burst = 0) {
  const k = 100 / 282;
  const eyes = p.expression.eyes.flatMap(([width, h, w, bend, offset], index) => {
    const x = (index ? 1 : -1) * (width > 28 ? 31 : 28);
    const open = 1 - p.blink;
    const dx = p.dx * 1.22 * 0.86, dy = p.dy * 1.18 * 0.86;
    const point = (u: number, v: number) => [
      k * (dx + 1.22 * u * Math.cos(p.angle) - 1.18 * v * Math.sin(p.angle)),
      k * (dy + 1.22 * u * Math.sin(p.angle) + 1.18 * v * Math.cos(p.angle)),
    ];
    h *= open;
    w = mix(20, w, open);
    bend *= open;
    return [mix(6, width, open) * k * 1.2,
      ...point(x - w / 2, offset - h / 2 - bend / 2),
      ...point(x, offset + 1.5 * bend),
      ...point(x + w / 2, offset + h / 2 - bend / 2 + 0.01)];
  });
  return [p.x * k, p.y * k * 0.86, p.r * 1.32 * 0.86, 1 - p.s * 0.55, 1 + p.s * 0.86,
    p.blink > 0.5 ? faces.indexOf("blink") : faceIndex, Math.max(p.stars, burst), ...eyes]
    .map(v => Number(v.toFixed(3)));
}

function sample() {
  const expressions = faces.map(face => {
    const motion = transition("idle", 0, 0, true, undefined, undefined, face === "blink" || face === "wink" ? "drowsy" : face);
    const p = face === "wink" ? pose(transition("idle", 0, 0, false, undefined, "wink"), 0.35) : pose(motion, 0);
    return p.expression.features;
  });
  const nearest = (p: Pose) => {
    const features = p.expression.features;
    const distances = expressions.map(f => f.reduce((sum, v, i) =>
      sum + ((v - features[i]) * [1, 1, 0.1, 1, 1, 1, 0.1][i]) ** 2, 0));
    return distances.indexOf(Math.min(...distances));
  };
  for (const state of activityStatuses) {
    const motion = transition(state, 0, 0, state === "paused" || state === "offline");
    const rows = Array.from({ length: 126 }, (_, i) => {
      const t = i / fps;
      const p = pose(motion, t, 10);
      const burst = state === "completed" && t < 2.2 ? Math.sin(t * Math.PI / 2.2) : 0;
      return frame(p, nearest(p), burst);
    });
    // Join the repeating section without replaying the entry gesture.
    for (let i = 0; i < 6; i++) {
      const end = rows[120 + i];
      rows[120 + i] = end.map((v, j) => j === 5 || j === 6 ? v : +mix(v, rows[30 + i][j], (i + 1) / 6).toFixed(3));
    }
    tracks[state] = rows;
  }
  for (const face of avatarFaces) {
    tracks["face-" + face] = [frame(pose(transition("idle", 0, 0, true, undefined, undefined, face), 0), faces.indexOf(face))];
  }
  const reaction = (motion: Motion, action: Action) => {
    motion.reaction = { action, since: 0 };
    return Array.from({ length: 30 }, (_, i) => {
      const p = pose(motion, i / fps, 10);
      return frame(p, nearest(p));
    });
  };
  for (const gesture of avatarGestures) {
    tracks["gesture-" + gesture] = reaction(transition("idle", 0, 0, false), gesture);
  }
  for (const state of activityStatuses) {
    if (state === "idle" || state === "paused" || state === "offline" || state === "completed") continue;
    const action = state === "thinking" ? "glance" : state === "failed" ? "shake" : "nod";
    tracks["reaction-" + state] = reaction(transition(state, 0, 0, false), action);
  }
}

async function generate() {
  const shapes = avatarShapes.map(s => s.id);
  sample();
  // Wait for load before the headless document finishes. decode() can
  // resolve after Chromium has already serialized the document.
  const sheets = new Set(characterShapes.map(shape => storyImage(shape)));
  await Promise.all([...sheets].map(image => new Promise<void>((resolve, reject) => {
    if (!image) return resolve(); // Classic avatars are painted procedurally.
    if (image.complete && image.naturalWidth) return resolve();
    image.addEventListener("load", () => resolve(), { once: true });
    image.addEventListener("error", () => reject(new Error("Invalid character sheet")), { once: true });
  })));
  for (const shape of characterShapes) {
    atlas(shape, 240, (ctx, index) => {
      const face = faces[index];
      const motion = transition("idle", 0, 0, face !== "wink", undefined,
        face === "wink" ? "wink" : undefined, face === "wink" || face === "blink" ? "drowsy" : face);
      paintAvatar(ctx, { shape, material: "flat", color: "#21212b" }, motion, 0.35, [0, 0], true);
    });
  }
  for (const shape of shapes) for (const material of avatarMaterials) {
    atlas(shape + "-" + material, 180, (ctx, index) => {
      const color = avatarPalette[avatarColors[index]];
      ctx.drawImage(texture({ shape, material, color }, false), 0, 0, 180, 180);
    });
  }
  const manifest = {
    shapes, colors: avatarColors, materials: avatarMaterials, characters: characterShapes,
    palette: avatarColors.map(color => avatarPalette[color]), featured: featuredAvatars,
    faces: avatarFaces, gestures: avatarGestures, durations, states: activityStatuses,
    ink: avatarMaterials.flatMap(material => avatarColors.map(color => ink(material, avatarPalette[color]))),
    tracks,
  };
  const pre = document.createElement("pre");
  pre.textContent = JSON.stringify({ manifest, atlases });
  document.body.replaceChildren(pre);
}
generate().catch(error => { document.body.textContent = String(error); });
