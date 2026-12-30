import {
  clamp,
  mix,
  outline,
  rgb,
  sparkle,
  stops,
  TAU,
  texture,
  tint,
  type Appearance,
} from "./avatar-materials";
import { isCharacter, type Preset } from "./avatar-options";
import { drawStory } from "./avatar-story";
import { drawClassic } from "./avatar-classic";
import type { AgentActivityStatus } from "./agent-status";

export type AvatarAppearance = Omit<Appearance, "shape"> & { shape: Preset["shape"] };

// Left/right eyelid opening, brow lift and slope, smile, lip opening, brow asymmetry.
const characterFeatures = {
  natural:  [1, 1, 0, 0, 0.27, 0, 0],
  focus:    [0.69, 0.69, -4, 0.22, 0, 0, 0],
  curious:  [1.22, 0.91, 6, -0.06, 0.1, 0.42, 6],
  unsure:   [0.77, 1.03, 1, -0.1, -0.18, 0, -6],
  smile:    [0.87, 0.87, 3, 0, 0.83, 0.3, 0],
  joy:      [1.04, 1.04, 6, 0, 1, 1, 0],
  surprise: [1.26, 1.26, 10, -0.03, 0, 1, 0],
  concern:  [0.85, 0.85, 1, -0.32, -0.76, 0.12, 0],
  firm:     [0.86, 0.86, -3, 0.38, -0.1, 0, 0],
  drowsy:   [0, 0, -4, -0.07, 0, 0, 0],
  wink:     [1.05, 0, 3, 0, 0.84, 0.24, 4],
} as const;

const feedback = {
  idle: ["natural"],
  thinking: ["natural"],
  working: ["focus"],
  waiting: ["curious", "tilt"],
  queued: ["unsure"],
  collaborating: ["natural", "glance"],
  completed: ["joy", "hop"],
  failed: ["concern", "shake"],
  retrying: ["firm", "nod"],
  paused: ["drowsy"],
  offline: ["drowsy"],
} as const satisfies Record<AgentActivityStatus, readonly [keyof typeof faces, Action?]>;
const durations = {
  nod: 0.72,
  shake: 0.8,
  tilt: 1.16,
  glance: 1.22,
  startle: 0.86,
  hop: 0.96,
  laugh: 1.08,
  wink: 0.7,
  peek: 1.46,
  stretch: 1.96,
};
export type Action = keyof typeof durations;
export const avatarGestures = Object.keys(durations) as Action[];
export type Face = Exclude<keyof typeof faces, "joy">;
export type AvatarPreview = { face?: Face; gesture?: Action };
export type Pose = {
  x: number;
  y: number;
  r: number;
  s: number;
  dx: number;
  dy: number;
  angle: number;
  expression: Expression;
  blink: number;
  stars: number;
};
export type Motion = {
  state: AgentActivityStatus;
  face: keyof typeof faces;
  action?: Action;
  reaction?: { action: Action; since: number };
  since: number;
  offset: number;
  previous?: Pose;
  still: boolean;
};
export function transition(
  state: AgentActivityStatus,
  time: number,
  offset: number,
  still: boolean,
  last?: Motion,
  gesture?: Action,
  previewFace?: Face,
): Motion {
  const [face, action] = feedback[state];
  return {
    state,
    face: previewFace ?? face,
    action: still ? undefined : (gesture ?? action),
    still,
    since: time,
    offset,
    previous: last && !still ? pose(last, time) : undefined,
  };
}
// Pose coordinates use a 200-unit body, with positive y pointing down.
// Each eye is a round stroke: width, vertical span, horizontal span, bend, offset.
const bar = [22, 26, 0, 0, 0],
  dot = [17, 0, 0, 0, 0],
  arch = [12, 0, 29, -10, 0];
const faces = {
  natural: [bar, bar],
  focus: [dot, dot],
  curious: [
    [31, 12, 0, 0, 3],
    [16, 5, 0, 0, -5],
  ],
  unsure: [
    [13, -7, 21, 0, -11],
    [19, 18, 0, 0, 6],
  ],
  smile: [arch, arch],
  joy: [[22, 18, 0, 0, -4], [22, 18, 0, 0, -4]],
  surprise: [
    [35, 0, 0, 0, 0],
    [35, 0, 0, 0, 0],
  ],
  concern: [
    [12, -14, 22, 4, 6],
    [12, 14, 22, 4, 6],
  ],
  firm: [
    [15, 15, 23, 0, 0],
    [15, -15, 23, 0, 0],
  ],
  drowsy: [
    [11, 0, 23, 6, 6],
    [11, 0, 23, 6, 6],
  ],
};
export const avatarFaces = Object.keys(faces).filter(face => face !== "joy") as Face[];
type Expression = { eyes: number[][]; features: readonly number[] };
function expression(face: keyof typeof faces): Expression {
  return { eyes: faces[face], features: characterFeatures[face] };
}
const smooth = (t: number) => clamp(t) ** 2 * (3 - 2 * clamp(t));
function curve(t: number, ...values: number[]) {
  for (let i = 2; i < values.length; i += 2) {
    if (t <= values[i])
      return mix(values[i - 1], values[i + 1], smooth((t - values[i - 2]) / (values[i] - values[i - 2])));
  }
  return values[values.length - 1];
}
function blend(a: Expression, b: Expression, t: number): Expression {
  return {
    eyes: a.eyes.map((eye, i) => eye.map((v, j) => mix(v, b.eyes[i][j], t))),
    features: a.features.map((v, i) => mix(v, b.features[i], t)),
  };
}
export function pose(o: Motion, t: number, idleLift = 8): Pose {
  const { state, face } = o;
  const local = t + (o.offset ?? 0);
  const phase = local * TAU;
  const p: Pose = { x: 0, y: 0, r: 0, s: 0, dx: 0, dy: 0, angle: 0, expression: expression(face), blink: 0, stars: 0 };
  const wave = (period: number, offset = 0) => Math.sin(phase / period + offset);
  const q = t - (o.since ?? 0);
  if (!o.still && state !== "offline" && state !== "paused") {
    p.y = 3.6 * wave(3.7);
    p.s = 0.014 * wave(3.7, 0.6);
    p.r = 0.032 * wave(5.6);
    p.dx = 3 * wave(6.7);
    p.angle = 0.035 * wave(4.6);
    const blink = (local + 1.1) % 7.9;
    p.blink = curve(blink, 0, 0, 2.94, 0, 3.02, 1, 3.13, 0, 6.56, 0, 6.64, 1, 6.76, 0);
    switch (state) {
      case "idle": {
        if (face !== "natural") break;
        p.y = idleLift * wave(3.25);
        p.s = 0.036 * wave(3.25, 0.6);
        p.r = 0.065 * wave(5.6);
        if (q < 2) break;
        const glance = curve(local % 10, 0, 0, 6.1, 0, 6.55, 1, 7.35, 1, 7.95, 0);
        p.dx += 15 * glance;
        p.dy -= 7 * glance;
        p.r -= 0.1 * glance;
        if (glance) p.expression = blend(p.expression, expression("curious"), glance * 0.68);
        break;
      }
      case "completed":
        p.blink = 0;
        break;
      case "queued":
        p.dx = 12 * wave(4);
        p.r = -0.08;
        break;
      case "thinking": {
        const look = Math.tanh(wave(5.4, 1) * 3);
        p.expression = blend(p.expression, expression("curious"), Math.max(0, wave(5.4)) * 0.58);
        p.dx = 20 * look;
        p.dy = -16 + wave(2.7) * 4;
        p.r = 0.14 * Math.tanh(wave(5.4, 0.78) * 2);
        p.y += 4 * wave(2.7);
        break;
      }
      case "working":
        p.dx = 10 * Math.asin(wave(1.75));
        p.dy = 11 + wave(0.8) * 3;
        p.y = 6 + 3 * wave(0.8);
        p.s = -0.048 + 0.026 * wave(0.8);
        p.r = 0.045 * wave(1.6);
        break;
      case "waiting":
        p.r = 0.19 * Math.tanh(wave(5.7) * 2);
        p.dy = -6;
        p.y += wave(2) * 3;
        break;
      case "collaborating":
        p.dx = 26 * Math.tanh(wave(3.2) * 2);
        p.r = wave(3.2, -0.3) * 0.11;
        break;
      case "failed":
        p.dy = 10;
        p.y = 9 + 2 * wave(4);
        p.s = -0.07;
        p.r = -0.05;
        break;
      case "retrying":
        p.y = 3 * wave(0.6);
        p.r = wave(0.9) * 0.05;
        break;
    }
  }
  if (state === "paused" || state === "offline") {
    p.s = -0.085;
    p.y = 11;
    p.r = 0.052;
  }
  if (face === "drowsy") p.dy += 5;
  if (face === "curious") p.r -= 0.055;
  if (state === "failed" && q < 0.55 && o.previous && o.action === "shake") {
    p.expression = blend(p.expression, expression("surprise"), curve(q, 0, 0, 0.13, 1, 0.23, 1, 0.55, 0));
    p.y -= curve(q, 0, 0, 0.18, 14, 0.55, 0);
  }
  if (o.previous && q < 0.28) {
    const f = smooth(q / 0.28);
    for (const key of ["x", "y", "r", "s", "dx", "dy", "angle"] as const)
      p[key] = mix(o.previous[key], p[key], f);
    p.expression = blend(o.previous.expression, p.expression, f);
  }
  // Pointer feedback has its own clock. The underlying state keeps advancing.
  const reaction = o.reaction && t - o.reaction.since < durations[o.reaction.action] ? o.reaction : undefined;
  const action = reaction?.action ?? o.action;
  const u = action ? (t - (reaction?.since ?? o.since)) / durations[action] : 1;
  if (action && u >= 0 && u < 1) {
    const hold = curve(u, 0, 0, 0.26, 1, 0.63, 1, 1, 0);
    const a = u * TAU;
    p.blink = 0;
    switch (action) {
      case "nod":
        p.dy += 20 * hold;
        p.s -= 0.105 * hold;
        p.y += 13 * hold - 4 * Math.sin(a * 2);
        break;
      case "shake":
        p.dx += Math.sin(a * 2) * 21 * Math.sin(a / 2);
        p.r += 0.16 * Math.sin(a * 2) * Math.sin(a / 2);
        break;
      case "tilt":
        p.r += curve(u, 0, 0, 0.3, 0.37, 0.46, 0.3, 0.61, 0.31, 0.86, -0.05, 1, 0);
        p.dy -= 6 * hold;
        break;
      case "glance":
        if (reaction && state === "thinking") {
          // Let the tracked pointer guide the eyes instead of looking off to the side.
          p.dx *= 1 - hold;
          p.dy *= 1 - hold;
          p.r = mix(p.r, -0.08, hold);
          p.expression = blend(p.expression, expression("natural"), hold);
        } else {
          p.dx -= 34 * hold;
          p.r -= 0.055 * hold;
        }
        break;
      case "startle":
        p.expression = blend(p.expression, expression("surprise"), hold);
        p.s += curve(u, 0, 0, 0.2, 0.15, 0.49, -0.05, 1, 0);
        p.y -= 19 * hold;
        break;
      case "hop": {
        const air = clamp((u - 0.18) / 0.5);
        p.y += curve(u, 0, 0, 0.13, 14, 0.24, 0, 0.62, 0, 0.73, 11, 1, 0) - 43 * 4 * air * (1 - air);
        p.s += curve(
          u,
          0,
          0,
          0.13,
          -0.16,
          0.26,
          0.14,
          0.45,
          0.015,
          0.64,
          0.085,
          0.73,
          -0.135,
          0.88,
          0.04,
          1,
          0,
        );
        p.r += 0.09 * Math.sin(a) * hold;
        if (state === "completed") p.stars = Math.sin(Math.PI * air);
        break;
      }
      case "laugh":
        p.expression = blend(p.expression, expression("smile"), hold);
        p.s += 0.06 * hold * wave(0.29);
        p.y -= hold * (7 + 6 * wave(0.29));
        break;
      case "wink":
        p.expression = blend(p.expression, {
          eyes: [p.expression.eyes[0], arch], features: characterFeatures.wink,
        }, hold);
        p.r += 0.08 * hold;
        break;
      case "peek":
        p.s -= 0.115 * hold;
        p.y += 18 * hold;
        p.dx += 23 * hold;
        p.dy -= 17 * hold;
        p.expression = blend(p.expression, expression("focus"), hold);
        break;
      case "stretch":
        p.s += curve(u, 0, 0, 0.12, -0.1, 0.42, 0.18, 0.58, 0.17, 0.87, -0.04, 1, 0);
        p.y -= p.s * 75;
        p.r += 0.08 * Math.sin(a);
        p.expression = blend(p.expression, expression("drowsy"), hold);
        break;
    }
  }
  return p;
}
function eyePath(c: CanvasRenderingContext2D, p: Pose) {
  p.expression.eyes.forEach(([width, h, w, bend, offset], i) => {
    const x = (i ? 1 : -1) * (p.expression.eyes[i][0] > 28 ? 31 : 28);
    const open = 1 - p.blink;
    h *= open;
    w = mix(20, w, open);
    bend *= open;
    c.lineWidth = mix(6, width, open);
    c.beginPath();
    c.moveTo(x - w / 2, offset - h / 2 - bend / 2);
    c.quadraticCurveTo(x, offset + 1.5 * bend, x + w / 2, offset + h / 2 - bend / 2 + 0.01);
    c.stroke();
  });
}
// Keep the glints inside the canvas even at the top of a jump.
function celebration(c: CanvasRenderingContext2D, time: number) {
  if (time < 0.12 || time > 2.3) return;
  c.save();
  const scale = c.canvas.width / 100;
  c.setTransform(scale, 0, 0, scale, 0, 0);
  for (const side of [-1, 1]) {
    const age = time - (side < 0 ? 0.29 : 0.12);
    const burst = curve(age, 0, 0, 0.23, 1, 0.74, 0.26, 1.08, 0.88, 1.94, 0);
    if (burst < 0.03) continue;
    const x = 50 + side * 36;
    const y = (side < 0 ? 40 : 29) - clamp(age / 1.94) * 17;
    c.fillStyle = "#ffc14d";
    c.beginPath();
    c.arc(x, y, 7.6 * burst, 0, TAU);
    c.fill();
    sparkle(c, x, y, 13 * burst);
  }
  c.restore();
}

export function paintAvatar(
  c: CanvasRenderingContext2D,
  appearance: AvatarAppearance,
  o: Motion,
  t: number,
  gaze: number[],
  small: boolean,
) {
  const { shape, material, color } = appearance;
  // Keep a visible breath at sidebar size, including the larger character view boxes.
  const p = pose(o, t, small ? (isCharacter(shape) ? 15 : 10) : 8);
  if (small) {
    p.r *= 1.32;
    p.dx *= 1.22;
    p.dy *= 1.18;
    p.stars = 0;
  }
  if (isCharacter(shape)) {
    if (shape === "talosClassic" || shape === "talosCat") drawClassic(c, p, gaze, small, shape === "talosCat");
    else drawStory(c, shape, p, gaze, small);
  } else {
    drawShape(c, { shape, material, color }, o, p, gaze, small, t);
  }
  if (small && o.state === "completed" && !o.still) celebration(c, t - o.since);
}

function drawShape(c: CanvasRenderingContext2D, { shape, material, color }: Appearance, o: Motion, p: Pose, [gx, gy]: number[], small: boolean, t: number) {
  const span = 282,
    amount = 0.86;
  const size = c.canvas.width;
  c.setTransform(size / span, 0, 0, size / span, size / 2, size / 2);
  c.clearRect(-span / 2, -span / 2, span, span);
  c.save();
  c.translate(p.x, p.y * amount);
  c.rotate(p.r * amount + gx * 0.08);
  c.scale(1 - p.s * amount * 0.64, 1 + p.s * amount);
  c.drawImage(texture({ shape, material, color }, small), -140, -140, 280, 280);
  if (material === "sticker" && !small && !o.still) {
    c.save();
    c.clip(outline(shape));
    const x = 145 * Math.sin(t * 0.7 + gx * 0.54);
    c.fillStyle = stops(c.createLinearGradient(x - 22, -10, x + 22, 10), ["#fff0", "#ffffff28", "#fff0"]);
    c.fillRect(-115, -115, 230, 220);
    c.restore();
  }
  if (p.stars) {
    sparkle(c, 100, -69, 17 * p.stars);
    sparkle(c, -106, -41, 11 * p.stars);
  }
  c.save();
  const offsets: Partial<Record<Appearance["shape"], number>> = {
    star: 10,
    triangle: 17,
    wedge: 12,
    heart: -4,
    octo: -3,
  };
  const dy = offsets[shape] ?? 0;
  c.translate(clamp(p.dx * amount + gx * 24, -32, 32), dy + clamp(p.dy * amount + gy * 17, -19, 19));
  c.rotate(p.angle * amount + gx * 0.06);
  if (["star", "triangle", "wedge", "kite", "heart", "pentagon"].includes(shape)) c.scale(0.84, 0.84);
  c.lineCap = "round";
  const [r, g, b] = rgb(color);
  const contrast = r * 0.21 + g * 0.72 + b * 0.07 > 185 ? "#211935" : "#fff";
  c.strokeStyle =
    {
      flat: contrast,
      plush: contrast,
      sticker: "#1d1437",
      matrix: tint(color, 0.4),
      jelly: r + g + b < 275 ? "white" : "#4b201b",
    }[material] ?? contrast;
  if (material === "matrix" || material === "plush") {
    c.shadowColor = material === "matrix" ? color : "#33142c77";
    c.shadowBlur = ((material === "matrix" ? 12 : 5) * size) / span;
    if (material === "plush") c.shadowOffsetY = (3 * size) / span;
  }
  if (small) {
    c.scale(1.22, 1.18);
    if (o.state === "completed") c.translate(0, -4);
  }
  eyePath(c, p);
  if (o.state === "completed") {
    c.beginPath();
    const half = small ? 15 : 10;
    c.moveTo(-half, 13);
    c.quadraticCurveTo(0, small ? 33 : 26, half, 13);
    c.lineWidth = small ? 9 : 6;
    c.stroke();
  }
  c.restore();
  if (material === "matrix" && size > 75) {
    c.clip(outline(shape));
    c.fillStyle = "#040e1a8a";
    for (let i = -112; i <= 112; i += 4) {
      c.fillRect(i - 1.1, -112, 1.25, 224);
      c.fillRect(-112, i - 1.1, 224, 1.25);
    }
  }
  c.restore();
}
