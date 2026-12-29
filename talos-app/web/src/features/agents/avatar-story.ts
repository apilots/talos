import storyUrl from "./assets/story-characters.webp";
import festivalUrl from "./assets/festival-characters.webp";
import { clamp, sparkle, TAU } from "./avatar-materials";
import type { Pose } from "./avatar-motion";
import type { CharacterShape, Preset } from "./avatar-options";

type StoryShape = Exclude<CharacterShape, "talosCat" | "talosClassic">;
type Context = CanvasRenderingContext2D;
type Rig = {
  url: string;
  // Pixel coordinates on the two transparent 1254 px character sheets.
  frame: [left: number, top: number, width: number, height: number];
  eyes: [center: number, y: number, halfGap: number, radius: number, height: number];
  mouth: [center: number, y: number, halfWidth: number];
  skin: string;
  muzzle?: string;
};
const rigs: Record<StoryShape, Rig> = {
  forestCourier: { url: storyUrl, frame: [48, 4, 535, 633], eyes: [315, 338, 60, 13, 21], mouth: [317, 418, 26], skin: "#ffca91" },
  skyPilot: { url: storyUrl, frame: [610, 76, 632, 560], eyes: [934, 348, 78, 14, 24], mouth: [935, 376, 33], skin: "#ffda52" },
  lightKeeper: { url: storyUrl, frame: [5, 644, 601, 609], eyes: [318, 908, 68, 11, 20], mouth: [322, 1032, 29], skin: "#f5a763" },
  potSprout: { url: storyUrl, frame: [610, 654, 629, 594], eyes: [925, 1010, 86, 15, 25], mouth: [926, 1050, 25], skin: "#e8763e" },
  luckyCat: { url: festivalUrl, frame: [84, 76, 458, 524], eyes: [322, 293, 84, 19, 29], mouth: [322, 337, 45], skin: "#ffebd5" },
  trailTanuki: { url: festivalUrl, frame: [654, 65, 552, 531], eyes: [938, 294, 78, 17, 27], mouth: [935, 351, 33], skin: "#63402e", muzzle: "#f8d1a1" },
  lionDance: { url: festivalUrl, frame: [39, 664, 558, 537], eyes: [320, 916, 106, 21, 31], mouth: [320, 1025, 25], skin: "#fff0d3" },
  redPanda: { url: festivalUrl, frame: [640, 663, 571, 535], eyes: [936, 948, 76, 17, 27], mouth: [935, 1006, 34], skin: "#d15925", muzzle: "#ffe3c1" },
};
const images = new Map<string, HTMLImageElement>();
export function storyImage(shape: Preset["shape"]) {
  if (!Object.hasOwn(rigs, shape)) return;
  const { url } = rigs[shape as StoryShape];
  let image = images.get(url);
  if (!image) {
    image = new Image();
    image.src = url;
    images.set(url, image);
  }
  return image;
}

const bodies = new Map<StoryShape, HTMLCanvasElement>();
// Prepare each rig once. Feather the edges of the moving features into the watercolor.
function body(shape: StoryShape, rig: Rig, image: HTMLImageElement) {
  const cached = bodies.get(shape);
  if (cached) return cached;
  const [x, y, w, h] = rig.frame;
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const c = canvas.getContext("2d");
  if (!c) return;
  c.drawImage(image, x, y, w, h, 0, 0, w, h);
  c.translate(-x, -y);
  function patch(cx: number, cy: number, rx: number, ry: number, color: string) {
    if (!c) return;
    c.save();
    c.translate(cx, cy);
    c.scale(rx, ry);
    const fill = c.createRadialGradient(0, 0, 0.73, 0, 0, 1);
    fill.addColorStop(0, color);
    fill.addColorStop(1, color + "00");
    c.fillStyle = fill;
    c.fillRect(-1, -1, 2, 2);
    c.restore();
  }
  const [cx, cy, gap, rx, ry] = rig.eyes;
  for (const side of [-1, 1]) patch(cx + side * gap, cy, (rx + 1) * 1.48, (ry + 1) * 1.48, rig.skin);
  const [mx, my, half] = rig.mouth;
  if (shape !== "skyPilot") patch(mx, my + 6, (half + 7) * 1.42, 22, rig.muzzle ?? rig.skin);
  bodies.set(shape, canvas);
  return canvas;
}

function eye(c: Context, p: Pose, rig: Rig, side: number, x: number, y: number, small: boolean) {
  const [cx, cy, gap, rx, ry] = rig.eyes;
  const [left, right, lift, slope, smile, , asymmetry] = p.expression.features;
  const lid = side < 0 ? left : right;
  const open = (small ? clamp(1 + (lid - 1) * 1.55, 0, 1.35) : lid) * (1 - p.blink);
  const radius = (small ? Math.max(26, rx * 1.7) : rx) * (1 + Math.max(0, open - 1) * 0.7);
  c.save();
  c.translate(cx + side * gap + x, cy + y - lift * 0.55 + side * asymmetry);
  c.rotate(-side * slope);
  if (small) c.scale(1, 1.28);
  c.fillStyle = "#251914";
  c.strokeStyle = "#321d16";
  c.lineWidth = small ? 11 : 5;
  if (open < 0.2) {
    c.beginPath();
    c.moveTo(-radius, 1);
    c.quadraticCurveTo(0, smile > 0.5 ? -18 : 13, radius, 1);
    c.stroke();
  } else {
    c.beginPath();
    c.ellipse(0, 0, radius, ry * open, 0, 0, TAU);
    if (small) {
      c.strokeStyle = "#fff1d9";
      c.lineWidth = 10;
      c.stroke();
      c.strokeStyle = "#321d16";
    }
    c.fill();
    c.fillStyle = "#fff9eb";
    c.beginPath();
    c.ellipse(-radius * 0.18, -ry * open * 0.46, radius * 0.4, ry * open * 0.24, 0, 0, TAU);
    c.fill();
    if (smile > 0.74) {
      c.beginPath();
      c.arc(radius * 0.34, ry * open * 0.3, radius * 0.19, 0, TAU);
      c.fill();
    }
  }
  if (Math.abs(slope) >= 0.09 || Math.abs(asymmetry) > 2) {
    c.beginPath();
    c.moveTo(-rx, -ry - 11);
    c.quadraticCurveTo(0, -ry - 15 - lift, rx, -ry - 11);
    c.stroke();
  }
  c.restore();
}

function mouth(c: Context, shape: StoryShape, rig: Rig, p: Pose, small: boolean) {
  const [, , , , smile, opening] = p.expression.features;
  const [cx, cy, half] = rig.mouth;
  const animal = shape === "luckyCat" || shape === "trailTanuki" || shape === "redPanda";
  const beak = shape === "skyPilot";
  c.save();
  c.translate(cx, cy);
  if (small) c.scale(1.22, 1.24);
  c.strokeStyle = "#49251a";
  c.fillStyle = "#65271f";
  c.lineWidth = small ? 12 : 4;
  const width = half * (0.88 + 0.33 * smile);
  const edge = beak ? 0 : -smile * 9;
  if (animal) {
    c.beginPath();
    c.moveTo(0, -12);
    c.lineTo(0, 1);
    c.stroke();
  }
  c.beginPath();
  c.moveTo(-width, edge);
  if (animal && smile >= 0 && opening < 0.5) {
    c.quadraticCurveTo(-width / 2, 23, 0, 1);
    c.quadraticCurveTo(width / 2, 23, width, edge);
  } else {
    const curve = smile * (beak ? 7 : 23);
    c.quadraticCurveTo(0, curve, width, edge);
    if (opening > 0.08) {
      c.quadraticCurveTo(0, curve + opening * (beak ? 25 : 49), -width, edge);
      c.fill();
    }
  }
  c.stroke();
  if (!beak && opening > 0.7 && smile > 0.6) {
    c.clip();
    c.beginPath();
    c.ellipse(0, 31, half * 0.63, 11, 0, 0, TAU);
    c.fillStyle = "#ee9381";
    c.fill();
  }
  c.restore();
}

export function drawStory(c: Context, shape: StoryShape, p: Pose, [gx, gy]: number[], small: boolean) {
  const image = storyImage(shape);
  // The dimensions can arrive before the pixels. Never cache an undecoded sheet.
  if (!image?.complete || !image.naturalWidth) {
    c.resetTransform();
    c.clearRect(0, 0, c.canvas.width, c.canvas.height);
    return;
  }
  const rig = rigs[shape];
  const sprite = body(shape, rig, image);
  if (!sprite) return;
  const [x, y, w, h] = rig.frame;
  const span = Math.max(w, h) * 1.11;
  const scale = c.canvas.width / span;
  c.setTransform(scale, 0, 0, scale, 0, 0);
  c.clearRect(0, 0, span, span);
  c.save();
  const bounce = shape === "skyPilot" ? 1.7 : shape === "lightKeeper" ? 0.8 : 1.25;
  c.translate(span / 2, span / 2 + clamp(p.y * bounce, -29, 26));
  c.rotate(p.r * (small || shape === "lionDance" ? 0.78 : 0.52) + gx * 0.04);
  c.scale(1 - p.s * (small ? 0.46 : 0.25), 1 + p.s * (small ? 0.5 : 0.27));
  c.translate(-x - w / 2, -y - h / 2);
  c.lineCap = "round";
  if (shape === "potSprout") {
    const cut = 810 - y;
    c.drawImage(sprite, 0, cut, w, h - cut, x, 810, w, h - cut);
    c.save();
    c.translate(926, 810);
    c.rotate(-p.r * 0.4 + p.dx * 0.002 + p.s * 0.67);
    c.drawImage(sprite, 0, 0, w, cut, x - 926, -cut + 1, w, cut);
    c.restore();
  } else {
    c.drawImage(sprite, x, y);
  }
  const dx = clamp(p.dx * 0.5 + gx * 11, -15, 15);
  const dy = clamp(p.dy * 0.47 + gy * 7, -10, 10);
  for (const side of [-1, 1]) eye(c, p, rig, side, dx, dy, small);
  mouth(c, shape, rig, p, small);
  if (p.stars > 0) {
    const accents: Record<StoryShape, [number, number]> = {
      forestCourier: [346, 152], skyPilot: [1044, 129], lightKeeper: [225, 737], potSprout: [1013, 726],
      luckyCat: [334, 522], trailTanuki: [926, 115], lionDance: [319, 821], redPanda: [963, 1102],
    };
    sparkle(c, ...accents[shape], 32 * p.stars);
  }
  c.restore();
}
