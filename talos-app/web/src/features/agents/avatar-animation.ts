import { paintAvatar, transition, avatarGestures, type Action, type AvatarAppearance, type AvatarPreview, type Motion } from "./avatar-motion";
import type { AgentActivityStatus } from "./agent-status";
import { storyImage } from "./avatar-story";

export type AvatarInteraction = "live" | "preview";
type Draw = (time: number) => void;
const visible = new Set<Draw>();
let frame = 0;

function paint(time: number) {
  visible.forEach((draw) => draw(time));
  frame = visible.size ? requestAnimationFrame(paint) : 0;
}

// All visible avatars share one clock. Decorative thumbnails only paint once.
export function animateAvatar(
  canvas: HTMLCanvasElement,
  appearance: AvatarAppearance,
  status: AgentActivityStatus,
  previous: { current: Motion | undefined },
  thumbnail: boolean,
  interactive?: AvatarInteraction,
  preview?: AvatarPreview,
) {
  if (typeof Path2D === "undefined" || typeof DOMMatrix === "undefined") return;
  const context = canvas.getContext("2d");
  if (!context) return;
  const media = window.matchMedia("(prefers-reduced-motion: reduce)");
  const offset = previous.current?.offset ?? Math.random() * 8;
  const now = () => performance.now() / 1000;
  const still = () => thumbnail || media.matches || status === "paused" || status === "offline";
  const start = (last?: Motion) => {
    const next = transition(status, now(), offset, still(), last, preview?.gesture, preview?.face);
    previous.current = next;
    return next;
  };
  let motion = start(previous.current);
  let last = 0;
  let small = false;
  let inView = true;
  let hoverAt = 0;
  const gaze = [0, 0];
  const draw = (ms: number) => {
    const time = ms / 1000;
    if (hoverAt && time >= hoverAt) {
      hoverAt = 0;
      if (!motion.still) motion.reaction = { action: "tilt", since: time };
    }
    const age = time - (motion.reaction?.since ?? motion.since);
    if (last && ms - last < (age < 2 || status !== "idle" ? 30 : 50)) return;
    last = ms;
    const style = canvas.parentElement?.style;
    for (const [i, axis] of ["x", "y"].entries()) {
      const target = motion.still ? 0 : Number(style?.getPropertyValue("--gaze-" + axis) || 0);
      gaze[i] += (target - gaze[i]) * 0.48;
    }
    paintAvatar(context, appearance, motion, time, gaze, small);
  };
  const update = () => {
    visible.delete(draw);
    if (!inView) {
      hoverAt = 0;
      return;
    }
    last = 0;
    draw(performance.now());
    if (!motion.still) {
      visible.add(draw);
      if (!frame) frame = requestAnimationFrame(paint);
    }
  };
  const resize = () => {
    // Expression contrast follows the displayed size, independent of pixel density.
    small = canvas.clientWidth <= 48;
    const size = Math.max(
      48,
      Math.min(360, Math.round(canvas.clientWidth * Math.max(2, window.devicePixelRatio))),
    );
    if (size !== canvas.width) canvas.width = canvas.height = size;
    update();
  };
  const preference = () => {
    hoverAt = 0;
    motion = start();
    update();
  };
  const image = storyImage(appearance.shape);
  if (image && !image.complete) image.addEventListener("load", update, { once: true });
  if (thumbnail) {
    resize();
    return () => image?.removeEventListener("load", update);
  }
  const observer =
    typeof IntersectionObserver === "undefined"
      ? null
      : new IntersectionObserver(([entry]) => {
          inView = entry.isIntersecting;
          update();
        });
  const sizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(resize);
  observer?.observe(canvas);
  sizeObserver?.observe(canvas);
  const events = new AbortController();
  const { signal } = events;
  if (interactive === "live" && status === "idle") {
    const leave = () => { hoverAt = 0; };
    canvas.addEventListener("pointerenter", event => {
      if (!motion.still && event.pointerType !== "touch") hoverAt = now() + 0.65;
    }, { signal });
    canvas.addEventListener("pointerleave", leave, { signal });
    canvas.addEventListener("pointercancel", leave, { signal });
  }
  if (interactive && status !== "completed") {
    let gesture = 0;
    let lastClick = -Infinity;
    canvas.addEventListener("click", () => {
      if (motion.still) return;
      hoverAt = 0;
      const since = now();
      const action = interactive === "preview" && status === "idle"
        ? avatarGestures[gesture++ % avatarGestures.length]
        : clickAction(status, since - lastClick < 0.65);
      lastClick = since;
      motion.reaction = { action, since };
    }, { signal });
  }
  media.addEventListener("change", preference, { signal });
  resize();
  return () => {
    visible.delete(draw);
    image?.removeEventListener("load", update);
    observer?.disconnect();
    sizeObserver?.disconnect();
    events.abort();
  };
}

function clickAction(status: AgentActivityStatus, repeated: boolean): Action {
  if (status === "thinking") return "glance";
  if (status === "failed") return "shake";
  if (status !== "idle") return "nod";
  const choices: Action[] = repeated ? ["startle", "shake", "hop"] : ["wink", "nod", "laugh"];
  return choices[Math.floor(Math.random() * choices.length)];
}
