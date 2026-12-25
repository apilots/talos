import { useEffect, useRef, useState } from "react";
import { AppProtocol, TalosApiError, TalosStreamTerminatedError, type SessionActiveTurnResponse, type SessionHistoryResponse, type TimelineActiveTurn } from "@talos/sdk-browser";

import { getActiveTurn, subscribeTimelineEvents } from "../api";
import { applyStreamEventBatch, restoreActiveTurn } from "../stream-events";
import { applyTimelineRecoverySnapshot } from "../timeline-recovery";
import type { useSessionMessageQueue } from "./useSessionMessageQueue";
import { useConnectionKey } from "./useChatQueries";
import { connectionScope } from "@/shared/store/connection-scope";
import { useAppStore } from "@/shared/store/app-store";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { createTimelineEventBatcher } from "../timeline-event-batcher";
import {
  bumpSessionGeneration, getSessionGeneration, readProtocolHistoryGeneration,
  sessionGenerationScopeKey, useSessionGeneration, type CompletionSideEffect,
} from "./rowIdentityLedger";

const RECONNECT_DELAY_MS = 2_000;
const EVENT_CURSOR_EXPIRED_CODE = AppProtocol.ErrorCode.EventCursorExpired;

export function useSessionTimelineEvents(
  sessionId: string,
  afterEventId: string | undefined,
  enabled: boolean,
  onTerminalTurn: (() => void | Promise<void>) | undefined,
  queue: Pick<ReturnType<typeof useSessionMessageQueue>, "onOpen" | "onDisconnect" | "onMessageQueueChanged"> | undefined,
  historyOptions: {
    onCompletedTurn?: (turn: SessionHistoryResponse["data"][number], eventId: string) => void;
    /** Invoked ONLY on live turn completion/failure; silent replays, resyncs, and resets never trigger this. */
    onLiveTurnCompleted?: (effect: CompletionSideEffect) => void;
    onNotice?: (event: import("@talos/sdk-browser").TimelineEvent) => void;
    onActiveTurnMetadata?: (snapshot: Pick<NonNullable<SessionActiveTurnResponse["activeTurn"]>, "identity" | "automationInput">) => boolean;
    observerComputerId?: string;
    activeTurnState?: SessionActiveTurnResponse;
    history: SessionHistoryResponse | undefined;
    stableEventSeq: number;
    reloadHistory: () => Promise<SessionHistoryResponse>;
  },
) {
  const scope = useConnectionKey();
  const computerId = historyOptions.observerComputerId;
  const generationScopeKey = sessionGenerationScopeKey(scope, sessionId, computerId);
  const sessionGeneration = useSessionGeneration(generationScopeKey);
  const stopSubscriptionRef = useRef<(() => void) | undefined>(undefined);
  const [retryGeneration, setRetryGeneration] = useState(0);
  const onTerminalTurnRef = useRef(onTerminalTurn);
  onTerminalTurnRef.current = onTerminalTurn;
  const queueRef = useRef(queue);
  queueRef.current = queue;
  const historyOptionsRef = useRef(historyOptions);
  historyOptionsRef.current = historyOptions;
  const afterEventIdRef = useRef(afterEventId);
  afterEventIdRef.current = afterEventId;

  useEffect(() => {
    if (!enabled) return;
    const readCurrentTurn = () => computerId ? getActiveTurn(sessionId, computerId) : getActiveTurn(sessionId);
    let activeGeneration = sessionGeneration;
    let disposed = false;
    let controller = new AbortController();
    let reconnectTimer: number | undefined;
    let finishReconnectDelay: (() => void) | undefined;
    let batcher: ReturnType<typeof createTimelineEventBatcher> | undefined;
    const isCurrentSubscription = (signal?: AbortSignal) =>
      !disposed && !signal?.aborted && connectionScope(useAppStore.getState().connection) === scope && getSessionGeneration(generationScopeKey) === activeGeneration;
    const stream = useAppStore.getState().streams[sessionId];
    const stableEventSeq = historyOptionsRef.current.stableEventSeq;
    let subscriptionCursor = (stream?.lastEventSeq ?? 0) >= stableEventSeq
      ? stream?.lastEventId ?? afterEventIdRef.current
      : afterEventIdRef.current;

    const initialState = historyOptionsRef.current.activeTurnState;
    const initialSnapshot = initialState?.activeTurn;
    const initialGeneration = readProtocolHistoryGeneration(initialState);
    if (initialSnapshot && stream?.activeTurnId === initialSnapshot.identity.turnId) {
      restoreActiveTurn(sessionId, initialSnapshot, initialGeneration, generationScopeKey);
    }
    let needsBootstrap = initialSnapshot !== undefined &&
      (initialSnapshot === null ? !stream?.isStreaming :
        !stream?.lastEventId || stream.activeTurnId !== initialSnapshot.identity.turnId ||
        (stream.lastEventSeq ?? 0) < initialSnapshot.lastEventSeq);
    const bindActiveMetadata = (snapshot: TimelineActiveTurn) => {
      const completed = historyOptionsRef.current.onActiveTurnMetadata?.(snapshot);
      const current = useAppStore.getState().streams[sessionId];
      if (!snapshot.automationInput) return;
      if (current?.activeTurnId === snapshot.identity.turnId) {
        useAppStore.getState().setStreamMeta(sessionId, { automationInput: snapshot.automationInput });
      } else if (!completed) {
        useAppStore.getState().setStreamMeta(sessionId, { pendingAutomationInputs: {
          ...current?.pendingAutomationInputs, [snapshot.identity.turnId]: snapshot.automationInput,
        } });
      }
    };
    const reconcileHistory = async (current: SessionActiveTurnResponse, history: SessionHistoryResponse) => {
      const coversCompleted = (value: SessionHistoryResponse) =>
        (value.data.at(-1)?.completedEventSeq ?? 0) >= current.lastCompletedEventSeq;
      if (!coversCompleted(history)) {
        history = await historyOptionsRef.current.reloadHistory();
        if (!coversCompleted(history)) throw new Error("Session history does not cover the running Turn read.");
      }
      return history;
    };
    const subscribe = async () => {
      for (let attempt = 0; !disposed; attempt += 1) {
        const subscriptionController = new AbortController();
        controller = subscriptionController;
        // Reconnect catch-up replays terminals finished while disconnected silently until onOpen settles.
        let replayingReconnect = attempt > 0;
        let replayCeilingSeq = attempt === 0 ? (initialState?.lastCompletedEventSeq ?? 0) : 0;
        if (attempt > 0 && useAppStore.getState().streams[sessionId]?.isStreaming) {
          useAppStore.getState().setStreamMeta(sessionId, {
            connectionState: "reconnecting", reconnectAttempt: attempt, showReconnectControls: false,
          });
        }
        let reconciliationError: unknown;
        try {
          if (needsBootstrap) {
            const loadedHistory = historyOptionsRef.current.history;
            if (!loadedHistory) throw new Error("Session history must load before restoring the running Turn.");
            const history = await reconcileHistory(initialState!, loadedHistory);
            if (!isCurrentSubscription(subscriptionController.signal)) return;
            const completed = !initialSnapshot || history.data.some((turn) => turn.identity.turnId === initialSnapshot.identity.turnId);
            if (completed) subscriptionCursor = history.lastStableEventId ?? undefined;
            else if (initialSnapshot) {
              restoreActiveTurn(sessionId, initialSnapshot, initialGeneration, generationScopeKey);
              subscriptionCursor = initialSnapshot.lastEventId;
            }
            needsBootstrap = false;
          }
          const completedBeforeSubscription = historyOptionsRef.current.history?.data.at(-1)?.completedEventSeq ?? 0;
          const attemptBatcher = createTimelineEventBatcher((events) => {
            if (!isCurrentSubscription(subscriptionController.signal)) return events.length;
            let floorSeq = historyOptionsRef.current.stableEventSeq;
            const accepted: typeof events = [];
            for (const event of events) {
              const eventGen = readProtocolHistoryGeneration(event);
              if (eventGen !== undefined && eventGen < activeGeneration) continue;
              if (eventGen !== undefined && eventGen > activeGeneration) {
                // Switch generation BEFORE comparing eventSeq so low-seq events in the new generation render.
                activeGeneration = bumpSessionGeneration(generationScopeKey, eventGen);
                useAppStore.getState().resetStream(sessionId, { clearIdentities: true, historyGeneration: activeGeneration });
                floorSeq = 0;
                replayCeilingSeq = 0;
                replayingReconnect = false;
              }
              if (event.eventSeq > floorSeq) accepted.push(event);
            }
            const source = replayingReconnect || accepted.every((e) => e.eventSeq <= replayCeilingSeq) ? "replay" : "live";
            const consumed = applyStreamEventBatch(sessionId, accepted, 8, (turn, eventId) => historyOptionsRef.current.onCompletedTurn?.(turn, eventId), {
              scopeKey: generationScopeKey, historyGeneration: activeGeneration, source,
              onLiveTurnCompleted: (effect) => { if (effect.eventSeq > replayCeilingSeq) historyOptionsRef.current.onLiveTurnCompleted?.(effect); },
            });
            const applied = accepted.slice(0, consumed);
            const last = applied.at(-1);
            if (last) {
              const current = useAppStore.getState().streams[sessionId];
              subscriptionCursor = (current?.lastEventSeq ?? 0) >= last.eventSeq
                ? current?.lastEventId ?? last.eventId : last.eventId;
            }
            for (const event of applied) {
              if (event.event.type === "systemNotice") historyOptionsRef.current.onNotice?.(event);
              if (event.event.type === "systemNotice" || (event.event.type === "agent" &&
                  (event.event.data.payload.type === "turnCompleted" || event.event.data.payload.type === "turnFailed"))) {
                void onTerminalTurnRef.current?.();
              }
            }
            return consumed === accepted.length ? events.length : events.indexOf(applied.at(-1)!) + 1;
          }, (error) => { reconciliationError = error; subscriptionController.abort(); });
          batcher = attemptBatcher;
          await subscribeTimelineEvents(
            sessionId,
            (event) => attemptBatcher.push(event),
            subscriptionController.signal,
            subscriptionCursor,
            {
              onOpen: () => {
                if (!isCurrentSubscription(subscriptionController.signal)) return;
                useAppStore.getState().setStreamMeta(sessionId, { observationConnected: true });
                queueRef.current?.onOpen((error) => {
                  if (!isCurrentSubscription(subscriptionController.signal)) return;
                  reconciliationError = error;
                  subscriptionController.abort();
                });
                void (async () => {
                  await Promise.all([
                    onTerminalTurnRef.current?.(),
                    readCurrentTurn().then(async (current) => {
                      if (!isCurrentSubscription(subscriptionController.signal)) return;
                      const currentGen = readProtocolHistoryGeneration(current);
                      if (currentGen !== undefined && currentGen < activeGeneration) return;
                      if (replayingReconnect) {
                        replayCeilingSeq = Math.max(replayCeilingSeq, current.lastCompletedEventSeq, current.activeTurn?.lastEventSeq ?? 0);
                        replayingReconnect = false;
                      }
                      if (current.activeTurn) bindActiveMetadata(current.activeTurn);
                      if (current.lastCompletedEventSeq > completedBeforeSubscription) await historyOptionsRef.current.reloadHistory();
                    }),
                  ]);
                })().catch((error) => { reconciliationError = error; subscriptionController.abort(); });
              },
              onActiveTurnChanged: (notice) => {
                if (!isCurrentSubscription(subscriptionController.signal)) return;
                const active = notice.state.activeTurn;
                if (active?.identity.sessionId === sessionId) {
                  const store = useAppStore.getState();
                  const cur = store.streams[sessionId];
                  if (cur?.activeTurnId === active.identity.turnId) {
                    if (active.cancellationRequested || active.state === "cancelling") store.setStreamMeta(sessionId, { connectionState: "cancelling" });
                    else if (cur.connectionState === "cancelling") store.setStreamMeta(sessionId, { connectionState: "detached" });
                  }
                  bindActiveMetadata(active);
                }
                void onTerminalTurnRef.current?.();
              },
              onAutomationChanged: (change) => {
                if (change.sessionId !== sessionId || !isCurrentSubscription(subscriptionController.signal)) return;
                void (async () => {
                  await Promise.all([
                    onTerminalTurnRef.current?.(),
                    readCurrentTurn().then((current) => {
                      if (!isCurrentSubscription(subscriptionController.signal)) return;
                      const currentGen = readProtocolHistoryGeneration(current);
                      if (currentGen !== undefined && currentGen < activeGeneration) return;
                      if (current.activeTurn) bindActiveMetadata(current.activeTurn);
                    }),
                  ]);
                })().catch((error) => { reconciliationError = error; subscriptionController.abort(); });
              },
              onMessageQueueChanged: (change) => queueRef.current?.onMessageQueueChanged(change),
            },
            computerId,
          );
          throw new Error("Session event subscription closed.");
        } catch (caught: unknown) {
          batcher?.cancel();
          const error = reconciliationError ?? caught;
          if (disposed || (error instanceof Error && error.name === "AbortError")) return;
          useAppStore.getState().setStreamMeta(sessionId, { observationConnected: false });
          queueRef.current?.onDisconnect();
          let subscriptionError = error;
          const cursorExpired = error instanceof TalosApiError && error.code === EVENT_CURSOR_EXPIRED_CODE;
          const lagged = error instanceof TalosStreamTerminatedError && error.reason === "lagged";
          if (cursorExpired || lagged) {
            try {
              const [current, loadedHistory] = await Promise.all([
                readCurrentTurn(), historyOptionsRef.current.reloadHistory(),
              ]);
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              const currentGen = readProtocolHistoryGeneration(current);
              const historyGen = readProtocolHistoryGeneration(loadedHistory);
              if ((currentGen !== undefined && currentGen < activeGeneration) || (historyGen !== undefined && historyGen < activeGeneration)) continue;
              const history = await reconcileHistory(current, loadedHistory);
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              subscriptionCursor = applyTimelineRecoverySnapshot({
                sessionId, generationScopeKey, activeGeneration, current, history, fallbackCursor: subscriptionCursor,
              });
              await onTerminalTurnRef.current?.();
              continue;
            } catch (recoveryError: unknown) {
              subscriptionError = recoveryError;
            }
          }
          if (subscriptionError instanceof TalosApiError && subscriptionError.code === AppProtocol.ErrorCode.SessionHeld) {
            useAppStore.getState().setStreamError(sessionId, userVisibleError(subscriptionError, "Session is held by another owner."));
            return;
          }
          const exhausted = attempt >= 3;
          const state = useAppStore.getState();
          state.setStreamError(sessionId, userVisibleError(subscriptionError, "Session event subscription failed."));
          if (state.streams[sessionId]?.isStreaming) {
            state.setStreamMeta(sessionId, { connectionState: "detached", reconnectAttempt: attempt + 1, showReconnectControls: exhausted });
          }
          await new Promise<void>((resolve) => {
            finishReconnectDelay = resolve;
            reconnectTimer = window.setTimeout(() => { finishReconnectDelay = undefined; resolve(); }, RECONNECT_DELAY_MS);
          });
        }
      }
    };

    void subscribe();
    const stopSubscription = () => {
      if (disposed) return;
      disposed = true;
      if (connectionScope(useAppStore.getState().connection) === scope) useAppStore.getState().setStreamMeta(sessionId, { observationConnected: false });
      batcher?.cancel();
      controller.abort();
      queueRef.current?.onDisconnect();
      if (reconnectTimer !== undefined) window.clearTimeout(reconnectTimer);
      finishReconnectDelay?.();
    };
    stopSubscriptionRef.current = stopSubscription;
    return () => {
      stopSubscription();
      if (stopSubscriptionRef.current === stopSubscription) stopSubscriptionRef.current = undefined;
    };
  }, [scope, enabled, retryGeneration, sessionGeneration, generationScopeKey, sessionId, computerId]);

  return {
    retryTimeline: () => { stopSubscriptionRef.current?.(); setRetryGeneration((generation) => generation + 1); },
  };
}
