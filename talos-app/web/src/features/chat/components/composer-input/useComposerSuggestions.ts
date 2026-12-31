import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { SkillSuggestion } from "@talos/sdk-browser";

import { suggestSkills } from "../../api";
import { activeComposerTrigger, type ComposerTrigger } from "./composer-trigger";
import {
  filterComposerCommands,
  type ComposerCommandId,
  type ComposerSuggestion,
} from "./composer-suggestions";

interface UseComposerSuggestionsOptions {
  commands: readonly ComposerCommandId[];
  cursorIndex: number;
  enabled: boolean;
  isComposing: boolean;
  nodeId?: string;
  value: string;
}

export function useComposerSuggestions({
  commands,
  cursorIndex,
  enabled,
  isComposing,
  nodeId,
  value,
}: UseComposerSuggestionsOptions) {
  const [skills, setSkills] = useState<SkillSuggestion[]>([]);
  useTranslation("errors");
  const [error, setError] = useState<ReturnType<typeof userVisibleError>>();
  const [resolvedTrigger, setResolvedTrigger] = useState<ComposerTrigger | null>(null);
  const [selection, setSelection] = useState<{ index: number; keyboard: boolean }>();
  const [cancelledKey, setCancelledKey] = useState<string>();
  const trigger = useMemo(
    () => enabled && !isComposing ? activeComposerTrigger(value, cursorIndex) : null,
    [cursorIndex, enabled, isComposing, value],
  );
  const triggerKey = composerTriggerKey(trigger);
  const open = Boolean(trigger && triggerKey !== cancelledKey);
  const loading = Boolean(open && trigger !== resolvedTrigger);
  const currentError = trigger === resolvedTrigger ? error : undefined;

  useEffect(() => {
    if (!open || !trigger) {
      return;
    }

    let cancelled = false;
    const timer = window.setTimeout(() => {
      void (nodeId ? suggestSkills(trigger.query, 8, nodeId) : suggestSkills(trigger.query))
        .then((data) => {
          if (!cancelled) {
            setSkills(data);
            setError(undefined);
            setResolvedTrigger(trigger);
          }
        })
        .catch((requestError: unknown) => {
          if (!cancelled) {
            setSkills([]);
            setError(userVisibleError(requestError, "Unable to load Skills"));
            setResolvedTrigger(trigger);
          }
        });
    }, 120);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [nodeId, open, trigger]);

  const suggestions = useMemo<ComposerSuggestion[]>(() => {
    if (!open || !trigger) {
      return [];
    }
    const currentSkills = trigger === resolvedTrigger ? skills : [];
    const commandSuggestions = trigger.kind === "slash"
      ? filterComposerCommands(commands, trigger.query).filter(command => command.id !== "side" || (trigger.start === 0 && trigger.end === value.length))
      : [];
    return [
      ...commandSuggestions,
      ...currentSkills.filter((skill) => !(skill.scope === "system" && commands.some((command) => (command === "goal" || command === "loop") && command === skill.name))).map((skill): ComposerSuggestion => ({ type: "skill", skill })),
    ];
  }, [commands, skills, resolvedTrigger, open, trigger, value.length]);

  useEffect(() => {
    setSelection(undefined);
  }, [triggerKey]);

  useEffect(() => {
    if (cancelledKey && triggerKey !== cancelledKey) {
      setCancelledKey(undefined);
    }
  }, [cancelledKey, triggerKey]);

  const cancelCurrentTrigger = () => {
    setCancelledKey(triggerKey);
    setSelection(undefined);
  };

  const updateTriggerSession = (nextValue: string, nextCursorIndex: number) => {
    const nextTriggerKey = composerTriggerKey(
      activeComposerTrigger(nextValue, nextCursorIndex),
    );
    setCancelledKey((currentKey) =>
      currentKey && nextTriggerKey !== currentKey ? undefined : currentKey,
    );
  };

  return {
    cancelCurrentTrigger,
    error: currentError ? apiErrorMessage(currentError) : undefined,
    loading,
    open,
    selectedIndex: selection?.index ?? 0,
    explicitSelection: selection?.keyboard ?? false,
    setSelectedIndex: (index: number) => setSelection({ index, keyboard: false }),
    selectByKeyboard: (index: number) => setSelection({ index, keyboard: true }),
    suggestions,
    trigger,
    updateTriggerSession,
  };
}

function composerTriggerKey(trigger: ReturnType<typeof activeComposerTrigger>) {
  return trigger ? `${trigger.kind}:${trigger.start}:${trigger.end}:${trigger.query}` : undefined;
}
