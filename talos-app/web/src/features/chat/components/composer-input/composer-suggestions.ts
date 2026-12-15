import type { SkillSuggestion } from "@talos/sdk-browser";

const SESSION_COMMAND_IDS = ["compact", "clear", "status"] as const;

export type ComposerCommandId = ComposerSessionCommandId | "model" | "goal" | "loop" | "swarm";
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

export function availableComposerCommands({
  hasModels,
  hasSessionCommands,
  hasSwarm = hasSessionCommands,
}: {
  hasModels: boolean;
  hasSessionCommands: boolean;
  hasSwarm?: boolean;
}): ComposerCommandId[] {
  return [
    ...(hasSessionCommands ? SESSION_COMMAND_IDS : []),
    ...(hasModels ? (["model"] as const) : []),
    ...(hasSwarm ? (["swarm"] as const) : []),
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
