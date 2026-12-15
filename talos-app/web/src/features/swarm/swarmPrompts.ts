import type { AppProtocol } from "@talos/sdk-browser";

export function buildSwarmStartPrompt(swarmId: string, objective: string): string {
  return (
    `Swarm \`${swarmId}\` is pending confirmation for objective: ${objective}\n` +
    `Act as Coordinator: call \`swarm\` with \`planPreview\` to propose success criteria, ` +
    `member split (ownedPaths, exclusions, workspaceMode), maxConcurrency, and costWarning ` +
    `(or explain if tightly coupled), then wait for confirmation before adding members.`
  );
}

export function buildSwarmConfirmPrompt(swarmId: string): string {
  return (
    `Swarm \`${swarmId}\` is confirmed and active.\n` +
    `Act as Coordinator: spawn the planned specialists with \`swarm\` (\`add\`), ` +
    `coordinate their work via board posts, post a brief 1–2 line progress update in the main session ` +
    `at each milestone (workers spawned, handoff/landing, verification, completion), ` +
    `leave standing roles (\`verifier\`, \`integrator\`) in \`waiting\` (0 tokens) when completing a turn ` +
    `rather than \`kill\`ing them, and call \`swarm\` (\`complete\`) when all objectives and checks pass.`
  );
}

export function buildSwarmResumePrompt(
  swarmId: string,
  objective: string,
  standingMembers: ReadonlyArray<string>,
  status: AppProtocol.SwarmStatus,
  resumedSeq: number,
): string {
  if (status === "pendingConfirmation") {
    return buildSwarmStartPrompt(swarmId, objective);
  }
  const team = standingMembers.length === 0
    ? "no standing members yet"
    : standingMembers.map((member) => `@${member}`).join(", ");
  return (
    `Swarm \`${swarmId}\` resumed on existing board (#${resumedSeq}) for new turn objective: ${objective}\n` +
    `Standing team (asleep until you @mention them): ${team}.\n` +
    `Act as Coordinator: read the board if needed, reuse standing members via \`boardPost\` (@member) ` +
    `or \`add\` new specialists as needed, post a brief 1–2 line progress update in the main session ` +
    `at each milestone (workers spawned, handoff/landing, verification, completion), leave standing roles ` +
    `(\`verifier\`, \`integrator\`) in \`waiting\` (0 tokens) rather than \`kill\`ing them, and call \`complete\` when this turn's objective is done.`
  );
}

export interface CoordinatorTurnClient {
  turns?: {
    start?: (request: AppProtocol.StartTurnRequest) => Promise<unknown>;
  };
}

export async function dispatchCoordinatorTurnBestEffort(
  client: CoordinatorTurnClient,
  sessionId: string,
  text: string,
): Promise<void> {
  const startTurn = client.turns?.start;
  if (!startTurn) return;
  try {
    await startTurn({
      sessionId,
      input: { content: [{ type: "text", text }] },
      modelSelection: null,
      userPermissionMode: null,
      clientRequestId: null,
    });
  } catch (error) {
    const code = typeof error === "object" && error !== null && "code" in error
      ? (error as { code?: unknown }).code
      : undefined;
    if (code !== "activeTurnRunning") {
      throw error;
    }
  }
}
