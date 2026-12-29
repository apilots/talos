import { paintAvatar, transition, avatarGestures, type AvatarAppearance, type AvatarPreview, type Motion } from "./avatar-motion";
import type { AgentActivityStatus } from "./agent-status";
import { storyImage } from "./avatar-story";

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
  interactive: boolean,
  preview?: AvatarPreview,
) {
  if (typeof Path2D === "undefined" || typeof DOMMatrix === "undefined") return;
  const context = canvas.getContext("2d");
  if (!context) return;
  const media = window.matchMedia("(prefers-reduced-motion: reduce)");
  const offset = previous.current?.offset ?? Math.random() * 8;
  const now = () => performance.now() / 1000;
  const still = () => thumbnail || media.matches || status === "paused" || status === "offline";
  let motion = transition(status, now(), offset, still(), previous.current, preview?.gesture, preview?.face);
  previous.current = motion;
  let last = 0;
  let small = false;
  let inView = true;
  let gesture = 0;
  const gaze = [0, 0];
  const draw = (ms: number) => {
    const age = ms / 1000 - motion.since;
    if (last && ms - last < (age < 2 || status !== "idle" ? 30 : 65)) return;
    last = ms;
    const style = canvas.parentElement?.style;
    for (const [i, axis] of ["x", "y"].entries()) {
      const target = motion.still ? 0 : Number(style?.getPropertyValue("--gaze-" + axis) || 0);
      gaze[i] += (target - gaze[i]) * 0.48;
    }
    paintAvatar(context, appearance, motion, ms / 1000, gaze, small);
  };
  const update = () => {
    visible.delete(draw);
    if (!inView) return;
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
    motion = transition(status, now(), offset, still(), undefined, preview?.gesture, preview?.face);
    previous.current = motion;
    update();
  };
  const react = () => {
    if (motion.still || status !== "idle") return;
    motion = transition(status, now(), offset, false, motion, avatarGestures[gesture++ % avatarGestures.length]);
    previous.current = motion;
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
  if (interactive) canvas.addEventListener("click", react);
  media.addEventListener("change", preference);
  resize();
  return () => {
    visible.delete(draw);
    image?.removeEventListener("load", update);
    observer?.disconnect();
    sizeObserver?.disconnect();
    media.removeEventListener("change", preference);
    canvas.removeEventListener("click", react);
  };
}
