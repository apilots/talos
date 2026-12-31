import type { SkillSuggestion } from "@talos/sdk-browser";

const SESSION_COMMAND_IDS = ["compact", "clear", "status"] as const;

export type ComposerCommandId = ComposerSessionCommandId | "side" | "model" | "goal" | "loop";
export type ComposerSessionCommandId = (typeof SESSION_COMMAND_IDS)[number];

export interface ComposerCommandSuggestion {
  type: "command";
  id: ComposerCommandId;
}

interface ComposerSkillSuggestion {
  type: "skill";
  skill: SkillSuggestion;
}

export type ComposerSuggestion = ComposerCommandSuggestion | ComposerSkillSuggestion;

export function exactNativeLocalCommand(
  suggestions: readonly ComposerSuggestion[],
  query: string,
): ComposerCommandSuggestion | undefined {
  const name = query.toLowerCase();
  return suggestions.find((item): item is ComposerCommandSuggestion =>
    item.type === "command" && item.id !== "compact" && item.id === name,
  );
}

export function availableComposerCommands({
  hasModels,
  hasSessionCommands,
}: {
  hasModels: boolean;
  hasSessionCommands: boolean;
}): ComposerCommandId[] {
  return [
    ...(hasSessionCommands ? SESSION_COMMAND_IDS : []),
    ...(hasModels ? (["model"] as const) : []),
  ];
}

export function filterComposerCommands(
  commands: readonly ComposerCommandId[],
  query: string,
): ComposerCommandSuggestion[] {
  const normalizedQuery = query.trim().toLowerCase();
  return commands
    .filter((command) => command.startsWith(normalizedQuery))
    .map((id) => ({ type: "command", id }));
}
