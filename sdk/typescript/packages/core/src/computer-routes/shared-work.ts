import { RouteSelectionError } from "./types";

export interface SharedWork<T> {
  join(callerSignal?: AbortSignal): Promise<T>;
  hasWaiters(): boolean;
  isAborted(): boolean;
}

export function createSharedWork<T>(
  scopeSignal: AbortSignal,
  run: (workSignal: AbortSignal) => Promise<T>,
  onDone: () => void,
): SharedWork<T> {
  const workController = new AbortController();
  let evicted = false;
  const evict = () => {
    if (evicted) return;
    evicted = true;
    onDone();
  };
  const onScopeAbort = () => {
    evict();
    workController.abort(scopeSignal.reason);
  };
  if (scopeSignal.aborted) onScopeAbort();
  else scopeSignal.addEventListener("abort", onScopeAbort, { once: true });

  let activeWaiters = 0;
  let settled = false;
  let promise: Promise<T> | null = null;

  const ensureStarted = (): Promise<T> => {
    if (!promise) {
      promise = run(workController.signal).finally(() => {
        settled = true;
        scopeSignal.removeEventListener("abort", onScopeAbort);
        evict();
      });
      promise.catch(() => undefined);
    }
    return promise;
  };

  return {
    hasWaiters: () => activeWaiters > 0,
    isAborted: () => workController.signal.aborted,
    join(callerSignal?: AbortSignal): Promise<T> {
      const abortError = (signal: AbortSignal): RouteSelectionError =>
        signal.reason instanceof RouteSelectionError
          ? signal.reason
          : new RouteSelectionError("accessRevoked", "Operation aborted.");
      if (callerSignal?.aborted) {
        return Promise.reject(abortError(callerSignal));
      }
      if (workController.signal.aborted) {
        return Promise.reject(abortError(workController.signal));
      }
      activeWaiters += 1;
      const activePromise = ensureStarted();
      return new Promise<T>((resolve, reject) => {
        let finished = false;
        const leave = () => {
          if (finished) return false;
          finished = true;
          callerSignal?.removeEventListener("abort", onCallerAbort);
          scopeSignal.removeEventListener("abort", onScopeSignalAbort);
          activeWaiters -= 1;
          if (activeWaiters === 0 && !settled) {
            evict();
            workController.abort();
          }
          return true;
        };
        const onCallerAbort = () => {
          if (leave()) reject(abortError(callerSignal!));
        };
        const onScopeSignalAbort = () => {
          if (leave()) reject(abortError(scopeSignal));
        };
        if (callerSignal?.aborted) onCallerAbort();
        else callerSignal?.addEventListener("abort", onCallerAbort, { once: true });
        if (scopeSignal.aborted) onScopeSignalAbort();
        else scopeSignal.addEventListener("abort", onScopeSignalAbort, { once: true });
        activePromise.then(
          (value) => {
            if (!leave()) return;
            resolve(value);
          },
          (error) => {
            if (!leave()) return;
            reject(
              error instanceof Error
                ? error
                : new RouteSelectionError("ambiguousPlatformError", "Shared route operation failed."),
            );
          },
        );
      });
    },
  };
}

export function combineAbortSignals(signals: ReadonlyArray<AbortSignal | undefined>): AbortSignal {
  const active = signals.filter((s): s is AbortSignal => s !== undefined);
  if (active.length === 0) return new AbortController().signal;
  if (active.length === 1) return active[0];
  if (typeof AbortSignal.any === "function") {
    return AbortSignal.any(active);
  }
  const controller = new AbortController();
  const cleanups: Array<() => void> = [];
  const abortAll = (reason: unknown) => {
    for (const cleanup of cleanups) cleanup();
    cleanups.length = 0;
    controller.abort(reason);
  };
  for (const s of active) {
    if (s.aborted) {
      abortAll(s.reason);
      return controller.signal;
    }
    const listener = () => abortAll(s.reason);
    s.addEventListener("abort", listener, { once: true });
    cleanups.push(() => s.removeEventListener("abort", listener));
  }
  return controller.signal;
}

export function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new RouteSelectionError("accessRevoked", "Operation aborted."));
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(new RouteSelectionError("accessRevoked", "Operation aborted."));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}
