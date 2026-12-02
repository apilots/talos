import { useEffect, useId, useMemo, useRef, useState, type RefObject } from "react";
import { Bookmark } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ChatRenderBlock } from "@/shared/types/ui";
import { cn } from "@/shared/lib/cn";
import styles from "./ChatTurnNavigation.module.css";
import { turnNavigationEntries } from "./turn-navigation";

const TICK_HEIGHT = 10;

/** A compact index of loaded Turns; older content keeps its normal paging owner. */
export function ChatTurnNavigation({ blocks, viewportRef }: {
  blocks: ChatRenderBlock[];
  viewportRef: RefObject<HTMLDivElement | null>;
}) {
  const { t } = useTranslation("chat");
  const turns = useMemo(() => turnNavigationEntries(blocks), [blocks]);
  const turnsRef = useRef(turns);
  turnsRef.current = turns;
  const anchorKey = JSON.stringify(turns.map(({ id, anchor }) => [id, anchor]));
  const [capacity, setCapacity] = useState(25);
  const [focused, setFocused] = useState<string>();
  const [active, setActive] = useState<string>();
  const [preview, setPreview] = useState<{ id: string; top: number; left: number }>();
  const navRef = useRef<HTMLElement>(null);
  const pointerFocusRef = useRef(false);
  const previewId = useId();
  const matchedActiveIndex = turns.findIndex(turn => turn.id === active);
  const activeIndex = matchedActiveIndex >= 0 ? matchedActiveIndex : turns.length - 1;
  const focusedIndex = turns.findIndex(turn => turn.id === focused);
  const start = Math.max(0, Math.min((focusedIndex >= 0 ? focusedIndex : activeIndex) - Math.floor(capacity / 2), turns.length - capacity));
  const previewIndex = turns.findIndex(turn => turn.id === preview?.id);
  const previewTurn = turns[previewIndex];

  const canNavigate = turns.length > 1;
  useEffect(() => {
    const navigation = navRef.current;
    if (!canNavigate || !navigation || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      setCapacity(Math.max(5, Math.floor((navigation.clientHeight - 20) / TICK_HEIGHT)));
      setPreview(undefined);
    });
    observer.observe(navigation);
    return () => observer.disconnect();
  }, [canNavigate]);

  useEffect(() => {
    const viewport = viewportRef.current;
    const observedTurns = turnsRef.current;
    if (!viewport || observedTurns.length < 2) return;
    const anchors = new Map(Array.from(viewport.querySelectorAll<HTMLElement>("[data-chat-user-block-id]"))
      .map(element => [element.dataset.chatUserBlockId, element]));
    let frame: number | undefined;
    const update = () => {
      frame = undefined;
      const atBottom = viewport.scrollHeight > viewport.clientHeight &&
        viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop < 2;
      if (atBottom) {
        setActive(observedTurns.at(-1)?.id);
        return;
      }
      const threshold = viewport.getBoundingClientRect().top + 80;
      let low = 0;
      let high = observedTurns.length - 1;
      while (low < high) {
        const middle = Math.ceil((low + high) / 2);
        if ((anchors.get(observedTurns[middle].anchor)?.getBoundingClientRect().top ?? Infinity) <= threshold) low = middle;
        else high = middle - 1;
      }
      setActive(observedTurns[low]?.id);
    };
    const schedule = () => { frame ??= requestAnimationFrame(update); };
    const releaseNavigation = () => {
      setFocused(undefined);
      setPreview(undefined);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "].includes(event.key)) releaseNavigation();
    };
    viewport.addEventListener("scroll", schedule, { passive: true });
    viewport.addEventListener("wheel", releaseNavigation, { passive: true });
    viewport.addEventListener("touchstart", releaseNavigation, { passive: true });
    viewport.addEventListener("pointerdown", releaseNavigation);
    viewport.addEventListener("keydown", onKeyDown);
    schedule();
    return () => {
      viewport.removeEventListener("scroll", schedule);
      viewport.removeEventListener("wheel", releaseNavigation);
      viewport.removeEventListener("touchstart", releaseNavigation);
      viewport.removeEventListener("pointerdown", releaseNavigation);
      viewport.removeEventListener("keydown", onKeyDown);
      if (frame !== undefined) cancelAnimationFrame(frame);
    };
  }, [anchorKey, viewportRef]);

  const jump = (index: number, focus = false) => {
    const turn = turns[index];
    const viewport = viewportRef.current;
    const anchor = Array.from(viewport?.querySelectorAll<HTMLElement>("[data-chat-user-block-id]") ?? [])
      .find(element => element.dataset.chatUserBlockId === turn?.anchor);
    if (!viewport || !anchor) return;
    setActive(turn.id);
    setFocused(focus ? turn.id : undefined);
    viewport.scrollTo({
      top: viewport.scrollTop + anchor.getBoundingClientRect().top - viewport.getBoundingClientRect().top - 24,
      behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth",
    });
    if (focus) requestAnimationFrame(() => Array.from(navRef.current?.querySelectorAll<HTMLButtonElement>("[data-turn-id]") ?? []).find(button => button.dataset.turnId === turn.id)?.focus());
  };

  const showPreview = (id: string, marker: HTMLButtonElement) => {
    const navigation = navRef.current;
    if (navigation) setPreview({
      id,
      top: marker.offsetTop + marker.offsetHeight / 2,
      left: navigation.getBoundingClientRect().right + 8,
    });
  };

  if (turns.length < 2) return null;
  return (
    <nav aria-label={t("turnNavigation")} className={styles.navigation} ref={navRef}
      onPointerDown={() => { pointerFocusRef.current = true; }}
      onKeyDownCapture={() => { pointerFocusRef.current = false; }}
      onMouseLeave={() => setPreview(undefined)} onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) { setPreview(undefined); setFocused(undefined); } }}>
      {start > 0 ? <button type="button" className={styles.marker} aria-label={t("earlierTurns")} onClick={() => jump(Math.max(0, start - 1), true)}><span aria-hidden="true" className={cn(styles.tick, styles.continuation)} /></button> : null}
      {turns.slice(start, start + capacity).map((turn, offset) => {
        const index = start + offset;
        const distance = preview ? Math.abs(index - previewIndex) : Infinity;
        const width = [26, 20, 14, 10][distance] ?? 6;
        const edgeDistance = Math.min(start > 0 ? offset : Infinity,
          start + capacity < turns.length ? capacity - 1 - offset : Infinity);
        const opacity = distance === 0 ? 1 : Math.min(1, (edgeDistance + 1) / 3);
        return <button
          type="button" key={turn.id} data-turn-index={index} data-turn-id={turn.id}
          aria-label={t("jumpToTurn", { question: turn.question || t("turnAttachment") })}
          aria-current={index === activeIndex ? "location" : undefined}
          aria-describedby={preview?.id === turn.id ? previewId : undefined}
          tabIndex={index === activeIndex ? 0 : -1}
          className={styles.marker}
          onMouseEnter={event => showPreview(turn.id, event.currentTarget)}
          onMouseLeave={() => setPreview(undefined)}
          onFocus={event => {
            if (!pointerFocusRef.current) setFocused(turn.id);
            showPreview(turn.id, event.currentTarget);
          }}
          onClick={() => jump(index, !pointerFocusRef.current)}
          onKeyDown={event => {
            const next = event.key === "ArrowUp" ? index - 1 : event.key === "ArrowDown" ? index + 1 : event.key === "Home" ? 0 : event.key === "End" ? turns.length - 1 : undefined;
            if (event.key === "Escape") setPreview(undefined);
            if (next !== undefined) { event.preventDefault(); jump(Math.max(0, Math.min(turns.length - 1, next)), true); }
          }}
        ><span aria-hidden="true" style={{ width, opacity }} className={cn(styles.tick,
          distance === 0 ? styles.highlight : !preview && index === activeIndex ? styles.current : undefined)} /></button>;
      })}
      {start + capacity < turns.length ? <button type="button" className={styles.marker} aria-label={t("laterTurns")} onClick={() => jump(Math.min(turns.length - 1, start + capacity), true)}><span aria-hidden="true" className={cn(styles.tick, styles.continuation)} /></button> : null}
      {previewTurn ? <div id={previewId} role="tooltip" style={{ top: `clamp(54px, ${preview?.top ?? 54}px, calc(100% - 54px))`, maxWidth: `max(0px, calc(100vw - ${preview?.left ?? 0}px - 1rem))` }} className={styles.preview}>
        <Bookmark aria-hidden="true" className={styles.bookmark} size={16} strokeWidth={1.5} />
        <p className={styles.question}>{previewTurn.question || t("turnAttachment")}</p>
        <p className={styles.answer}>{previewTurn.answer || t("turnNoFinalAnswer")}</p>
      </div> : null}
    </nav>
  );
}
