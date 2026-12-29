import { avatarShapes, type BodyShape, type Material } from "./avatar-options";

type Context = CanvasRenderingContext2D;
export type Appearance = { shape: BodyShape; material: Material; color: string };
const paths = new Map<BodyShape, Path2D>();
export function outline(shape: BodyShape) {
  const cached = paths.get(shape);
  if (cached) return cached;
  const path = avatarShapes.find((entry) => entry.id === shape)!.path;
  const body = new Path2D();
  body.addPath(new Path2D(path), new DOMMatrix([5, 0, 0, 5, -120, -120]));
  paths.set(shape, body);
  return body;
}
export const TAU = Math.PI * 2;
export const clamp = (x: number, lo = 0, hi = 1) => Math.max(lo, Math.min(hi, x));
export const mix = (a: number, b: number, t: number) => a + (b - a) * t;
export const rgb = (hex: string) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
export const tint = (color: string, amount: number) =>
  "rgb(" +
  rgb(color)
    .map((c) => Math.round(mix(c, amount > 0 ? 255 : 0, Math.abs(amount))))
    .join(",") +
  ")";
export function stops(gradient: CanvasGradient, colors: string[]) {
  colors.forEach((color, i) => gradient.addColorStop(i / (colors.length - 1), color));
  return gradient;
}
function surface(size: number) {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = size;
  return canvas;
}
export function sparkle(c: Context, x: number, y: number, r: number) {
  c.save();
  c.translate(x, y);
  c.scale(r * 0.76, r);
  const path = new Path2D("M0 -1Q.15 -.15 1 0Q.15 .15 0 1Q-.15 .15 -1 0Q-.15 -.15 0 -1");
  c.fillStyle = "#fff";
  c.fill(path);
  c.lineJoin = "round";
  c.lineWidth = 1.45 / r;
  c.strokeStyle = "#271b39";
  c.stroke(path);
  c.restore();
}

function sticker(c: Context, path: Path2D, color: string) {
  // Find the fold where a 45-degree tangent meets the silhouette.
  const scale = c.getTransform().a;
  let edge = 0;
  for (let y = -10; y <= 110; y += 2) {
    for (let x = 110; x > edge - y; x -= 2) {
      if (c.isPointInPath(path, (x + 140) * scale, (y + 140) * scale)) {
        edge = x + y;
        break;
      }
    }
  }
  const fold = (edge - 14) / 2;
  c.lineWidth = 18;
  let lo = 100,
    hi = -100;
  for (let u = -100; u <= 100; u++) {
    const x = (fold + 140 + u * Math.SQRT1_2) * scale,
      y = (fold + 140 - u * Math.SQRT1_2) * scale;
    if (c.isPointInPath(path, x, y) || c.isPointInStroke(path, x, y)) {
      lo = Math.min(lo, u);
      hi = Math.max(hi, u);
    }
  }
  const peel = hi - lo < 121 && hi > lo;
  c.save();
  if (peel) c.clip(new Path2D("M-180 -180H180V" + (fold * 2 - 180) + "L" + (fold * 2 - 180) + " 180H-180Z"));
  c.lineJoin = "round";
  c.shadowColor = "#22134450";
  c.shadowBlur = 6 * c.getTransform().a;
  c.shadowOffsetY = 3 * c.getTransform().a;
  c.strokeStyle = "#9488b6";
  c.lineWidth = 19;
  c.stroke(path);
  c.shadowColor = "transparent";
  c.strokeStyle = "#fff";
  c.lineWidth = 16;
  c.stroke(path);
  const palette =
    color === "#955bff"
      ? ["#ff86c2", "#fc95d3", "#c5afff", "#99dafa", "#9bfbe7", "#fff0a5", "#ff9bb0"]
      : color === "#ffa51d"
        ? ["#ff666c", "#ff965b", "#f5c348", "#e0de4b", "#fff592"]
        : color === "#2087ff"
          ? ["#6cffe2", "#68c6ff", "#5f98ff", "#8467fa", "#b3a7ff"]
          : [tint(color, 0.66), color, tint(color, 0.3), tint(color, 0.7), color, tint(color, -0.13)];
  c.fillStyle = stops(c.createLinearGradient(-90, -54, 92, 76), palette);
  c.fill(path);
  c.save();
  c.clip(path);
  c.fillStyle = stops(c.createLinearGradient(-70, -34, 70, 34), [
    "#fff0",
    "#fff0",
    "#ffffff20",
    "#ffffff70",
    "#fff1",
    "#fff0",
    "#ffffff50",
    "#fff0",
    "#fff0",
  ]);
  c.fillRect(-120, -120, 240, 240);
  for (let y = 24; y < 116; y += 4) {
    for (let x = -108; x < 110; x += 4) {
      const power = clamp((y + x * 0.24 - 32) / 67);
      c.fillStyle = "rgba(82,35,119," + power * 0.36 + ")";
      c.beginPath();
      c.arc(x + (y % 8) / 2, y, power * 1.3, 0, TAU);
      c.fill();
    }
  }
  for (const [x, y, r] of [
    [-57, -44, 11],
    [-47, -59, 5],
    [-26, 65, 9],
  ]) {
    const s = c.getTransform().a;
    if (c.isPointInPath(path, (x + 140) * s, (y + 140) * s)) sparkle(c, x, y, r);
  }
  c.restore();
  c.strokeStyle = "#221839";
  c.lineWidth = 2.8;
  c.stroke(path);
  c.restore();
  c.save();
  if (!peel) {
    c.restore();
    return;
  }
  c.translate(fold, fold);
  c.rotate(-Math.PI / 4);
  c.shadowColor = "#32185980";
  c.shadowBlur = 6 * c.getTransform().a;
  c.shadowOffsetY = 2 * c.getTransform().a;
  c.fillStyle = stops(c.createLinearGradient(0, -18, 0, 1), [
    "#b9b1e0",
    "#f9f9ff",
    "#ffffff",
    "#a59ec8",
    "#6b668e",
  ]);
  c.beginPath();
  c.moveTo(lo - 1, 0);
  c.quadraticCurveTo((lo + hi) / 2 - 5, -34, hi + 1, 0);
  c.closePath();
  c.fill();
  c.restore();
}

// Cache the neutral fibre field once per outline and resolution. Picking a new
// colour only maps the light and shade of those fibres onto the new base colour.
const fibres = new Map<Path2D, Map<number, ImageData>>();
function plush(c: Context, path: Path2D, color: string, small: boolean) {
  const size = c.canvas.width;
  const sizes = fibres.get(path) ?? new Map<number, ImageData>();
  let field = sizes.get(size);
  if (!field) {
    drawFibres(c, path, small);
    field = c.getImageData(0, 0, size, size);
    sizes.set(size, field);
    fibres.set(path, sizes);
  }
  const pixels = c.createImageData(size, size);
  const base = rgb(color);
  const output = pixels.data;
  for (let i = 0; i < output.length; i += 4) {
    const alpha = field.data[i + 3];
    if (!alpha) continue;
    const shade = (field.data[i] - 128) / 128;
    for (let channel = 0; channel < 3; channel++) {
      output[i + channel] = mix(base[channel], shade > 0 ? 255 : 0, Math.abs(shade));
    }
    output[i + 3] = alpha;
  }
  c.putImageData(pixels, 0, 0);
}

function drawFibres(c: Context, path: Path2D, small: boolean) {
  const color = "#808080";
  // Draw the fibres from the outside in, so the roots disappear under the next layer.
  let seed = 376;
  function random() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  }
  c.fillStyle = color;
  c.fill(path);
  const palette = Array.from({ length: 128 }, (_, i) => tint(color, (i - 66) / 125));
  const scale = c.getTransform().a;
  const count = small ? 2600 : 31500;
  const mask = c.getImageData(0, 0, c.canvas.width, c.canvas.height);
  for (let i = count; i > 0; i--) {
    const angle = random() * TAU;
    const radius = Math.sqrt(i / count) * 165;
    const x = Math.cos(angle) * radius,
      y = Math.sin(angle) * radius - 16;
    const p = Math.floor((y + 140) * scale) * mask.width + Math.floor((x + 140) * scale);
    if (Math.abs(x) > 114 || Math.abs(y) > 114 || !mask.data[p * 4 + 3]) continue;
    const wave = Math.sin(x * 0.18 + Math.cos(y * 0.21)) * Math.cos(y * 0.12 + x * 0.05);
    const flow = Math.atan2(y + 23 + 14 * Math.cos(0.07 * x), x + 12 * Math.sin(0.1 * y));
    const a = flow + wave * 0.73 + (random() - 0.5) * (1.3 + 1.9 * clamp(1 - radius / 50));
    const len = 3 + random() ** 2 * 12;
    const dx = Math.cos(a) * len,
      dy = Math.sin(a) * len + 2;
    const tone = clamp(
      Math.round(67 - y * 0.34 - x * 0.135 - radius * 0.016 + wave * 9 + (random() - 0.5) * 56),
      0,
      127,
    );
    c.strokeStyle = palette[tone];
    c.lineWidth = (small ? 3.4 : 0.92) * (0.4 + random());
    c.globalAlpha = 0.22 + random() * 0.52;
    c.beginPath();
    c.moveTo(x, y);
    c.quadraticCurveTo(x + dx * 0.6 + wave * 2, y + dy * 0.45, x + dx, y + dy);
    c.stroke();
  }
  c.globalAlpha = 1;
}
function matrix(c: Context, path: Path2D, color: string) {
  c.lineJoin = "round";
  c.lineWidth = 6;
  c.strokeStyle = "#090d19";
  c.stroke(path);
  c.lineWidth = 3.8;
  c.strokeStyle = stops(c.createLinearGradient(0, -100, 0, 100), ["#92aebe", "#3d4555", "#151725"]);
  c.stroke(path);
  c.clip(path);
  c.fillStyle = stops(c.createRadialGradient(-28, -23, 4, 0, 0, 122), [
    tint(color, -0.85),
    "#131e24",
    "#080e14",
  ]);
  c.fill(path);
  c.strokeStyle = "#0009";
  c.lineWidth = 6;
  c.stroke(path);
  c.fillStyle = "#ffffff09";
  for (let i = -110; i <= 110; i += 4) for (let j = -110; j <= 110; j += 4) c.fillRect(i, j, 2.65, 2.65);
}
function jelly(c: Context, path: Path2D, color: string) {
  c.fillStyle = stops(c.createLinearGradient(-65, -90, 48, 103), [
    tint(color, 0.33),
    color,
    tint(color, -0.09),
    tint(color, 0.3),
  ]);
  c.fill(path);
  c.clip(path);
  const scale = c.getTransform().a;
  // A blurred silhouette supplies a continuous height field for specular highlights.
  const size = c.canvas.width;
  const map = surface(size).getContext("2d")!;
  map.filter = "blur(" + scale * 9 + "px)";
  map.drawImage(c.canvas, 0, 0);
  const h = map.getImageData(0, 0, size, size).data;
  const pixels = c.getImageData(0, 0, size, size);
  const d = pixels.data,
    step = 4 * Math.max(1, Math.round(2 * scale));
  for (let i = 0; i < d.length; i += 4) {
    if (!d[i + 3]) continue;
    const j = i + 3;
    const nx = (h[j + step] - h[j - step]) / 43,
      ny = (h[j + step * size] - h[j - step * size]) / 43;
    const v = h[j] / 255;
    const shine =
      Math.exp(-((nx - 0.26) ** 2 + (ny - 0.48) ** 2) * 55) +
      Math.exp(-((nx + 0.32) ** 2 + (ny + 0.57) ** 2) * 42);
    const light = clamp(shine * 0.95 + 0.55 * Math.exp(-(((v - 0.61) * 13) ** 2)) + 0.26 * (nx + ny) ** 2);
    for (let k = i; k < i + 3; k++) d[k] = mix(d[k], 255, light);
  }
  c.putImageData(pixels, 0, 0);
}
const textures = new Map<string, HTMLCanvasElement>();
export function texture({ shape, material, color }: Appearance, small: boolean) {
  const key = [shape, material, color, small].join("/");
  const cached = textures.get(key);
  if (cached) return cached;
  const canvas = surface(small ? 144 : 360);
  const c = canvas.getContext("2d", { willReadFrequently: material === "jelly" || material === "plush" })!;
  c.scale(canvas.width / 280, canvas.width / 280);
  c.translate(140, 140);
  const path = outline(shape);
  if (material === "flat") {
    c.fillStyle = color;
    c.fill(path);
  } else ({ plush, matrix, sticker, jelly })[material](c, path, color, small);
  if (textures.size >= 64) textures.delete(textures.keys().next().value!);
  textures.set(key, canvas);
  return canvas;
}
