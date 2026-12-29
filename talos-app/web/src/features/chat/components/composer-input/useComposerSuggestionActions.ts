import type { KeyboardEvent, RefObject } from "react";

import type { ChatComposerProps } from "../ChatComposer.types";
import {
  replaceComposerTrigger,
  replaceComposerTriggerWithSkill,
} from "./composer-trigger";
import { exactNativeLocalCommand, type ComposerSuggestion } from "./composer-suggestions";
import type { useComposerSuggestions } from "./useComposerSuggestions";

interface ComposerSuggestionActionsOptions {
  draft: string;
  nativeSlashPassthrough?: boolean;
  modelTriggerRef: RefObject<HTMLButtonElement | null>;
  moveCursorToPosition: (cursorIndex: number) => void;
  onAutomationMode?: (mode: "goal" | "loop") => void;
  onSide?: () => void;
  onCommand?: ChatComposerProps["onCommand"];
  onDraftChange: (value: string) => void;
  onResetHistory: () => void;
  session: ReturnType<typeof useComposerSuggestions>;
}

/** Owns the distinct inline-insertion, direct-command, and cancellation interaction paths. */
export function useComposerSuggestionActions({
  draft,
  nativeSlashPassthrough,
  modelTriggerRef,
  moveCursorToPosition,
  onSide,
  onCommand,
  onAutomationMode,
  onDraftChange,
  onResetHistory,
  session,
}: ComposerSuggestionActionsOptions) {
  const selectSuggestion = (suggestion: ComposerSuggestion) => {
    const trigger = session.trigger;
    if (!trigger) {
      return;
    }

    onResetHistory();
    if (suggestion.type === "skill") {
      const next = replaceComposerTriggerWithSkill(draft, trigger, suggestion.skill.name);
      onDraftChange(next.value);
      moveCursorToPosition(next.cursorIndex);
      return;
    }

    if (suggestion.id === "side") {
      session.cancelCurrentTrigger();
      onSide?.();
      return;
    }
    const next = replaceComposerTrigger(draft, trigger, "");
    onDraftChange(next.value);
    if (suggestion.id === "model") {
      modelTriggerRef.current?.click();
      return;
    }

    moveCursorToPosition(next.cursorIndex);
    if (suggestion.id === "goal" || suggestion.id === "loop") {
      onAutomationMode?.(suggestion.id);
      session.cancelCurrentTrigger();
      return;
    }
    const execution = onCommand?.(suggestion.id);
    if (execution) {
      void execution.catch(() => undefined);
    }
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (!session.open || event.nativeEvent.isComposing) {
      return false;
    }

    const suggestionCount = session.suggestions.length;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (suggestionCount > 0) {
        const offset = event.key === "ArrowDown" ? 1 : -1;
        session.selectByKeyboard(Math.max(0, Math.min(suggestionCount - 1, session.selectedIndex + offset)));
      }
      return true;
    }

    if (event.key === "Enter" || event.key === "Tab") {
      let suggestion: ComposerSuggestion | undefined = session.suggestions[session.selectedIndex];
      const trigger = session.trigger;
      if (nativeSlashPassthrough && event.key === "Enter" && trigger?.kind === "slash"
        && trigger.start === 0 && trigger.query) {
        if (!session.explicitSelection) {
          if (trigger.end !== draft.length) return false;
          suggestion = exactNativeLocalCommand(session.suggestions, trigger.query);
        }
        if (!suggestion) return false;
      }
      event.preventDefault();
      if (suggestion) {
        selectSuggestion(suggestion);
      }
      return true;
    }

    if (event.key === "Escape") {
      event.preventDefault();
      session.cancelCurrentTrigger();
      return true;
    }

    return false;
  };

  return { handleKeyDown, selectSuggestion };
}
