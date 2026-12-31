import { PreviewImage } from "@/shared/ui/PreviewImage";
import { useEffect, useRef, useState, type ReactNode } from "react";

// Only visible gallery images participate. An opened file never waits for a card.
const waiting = new Set<() => void>();
let active = 0;
function schedule(start: (release: () => void) => void) {
  let running = false;
  const run = () => {
    waiting.delete(run);
    active++;
    running = true;
    start(release);
  };
  function release() {
    waiting.delete(run);
    if (!running) return;
    running = false;
    active--;
    waiting.values().next().value?.();
  }
  if (active < 2) run();
  else waiting.add(run);
  return release;
}

export function ImageCover({ url, fallback, onFailure }: { url: string; fallback: ReactNode; onFailure: (error?: unknown) => void }) {
  const fail = useRef(onFailure);
  useEffect(() => { fail.current = onFailure; }, [onFailure]);
  const [slot, setSlot] = useState<{ loaded: () => void; failed: (error?: unknown) => void }>();
  useEffect(() => {
    let finished = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const cancel = schedule(release => {
      function finish(failed: boolean, error?: unknown) {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        release();
        if (failed) fail.current(error);
      }
      // A silent transfer must not strand the rest of the gallery.
      timer = setTimeout(() => finish(true), 30_000);
      setSlot({ loaded: () => finish(false), failed: error => finish(true, error) });
    });
    return () => { finished = true; clearTimeout(timer); cancel(); };
  }, []);
  if (!slot) return fallback;
  return <PreviewImage thumbnail src={url} alt="" decoding="async" onLoad={slot.loaded} onFailure={slot.failed} />;
}
