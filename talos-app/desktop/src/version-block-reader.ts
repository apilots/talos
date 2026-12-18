export type VersionBlock = { reason: "BUSY" | "REQUIRED"; version: string } | { reason: "UNKNOWN" };

// Process exit can precede the final stderr chunk. Give it time to drain.
export function versionBlockReader(notify: (block: VersionBlock) => void) {
  let buffer = "";
  let block: VersionBlock | undefined;
  let fallback: ReturnType<typeof setTimeout> | undefined;
  let notified = false;

  function parse(line: string) {
    const match = /^TALOS_DESKTOP_(BUSY|REQUIRED)_VERSION=(\d+\.\d+\.\d+(?:-[\w.-]+)?(?:\+[\w.-]+)?)$/.exec(line);
    if (match) block = { reason: match[1] === "BUSY" ? "BUSY" : "REQUIRED", version: match[2] };
  }
  function report() {
    if (notified || !block || !fallback) return;
    clearTimeout(fallback);
    notified = true;
    notify(block);
  }
  return {
    stderr(chunk: string) {
      if (block) return;
      const lines = (buffer + chunk).split(/\r?\n/);
      buffer = lines.pop()!.slice(-256);
      for (const line of lines) {
        parse(line);
        if (block) break;
      }
      report();
    },
    blocked() {
      fallback = setTimeout(() => {
        parse(buffer);
        block ??= { reason: "UNKNOWN" };
        report();
      }, 300);
      report();
    },
  };
}
