import type { AppProtocol } from "@talos/sdk-core";
import { FileLibrary } from "@/features/files/FileLibrary";

export function TaloConsoleFilesTab({ active, nodeId, sessionId, phase, phaseLabel }: { active: boolean; nodeId: string; sessionId: string; phase: AppProtocol.ManagedWorkerPhase | undefined; phaseLabel: string }) {
  return <section id="talo-console-panel-files" role="tabpanel" aria-labelledby="talo-console-tab-files"><FileLibrary active={active} nodeId={nodeId} sessionId={sessionId} available={phase === "ready"} unavailableLabel={phaseLabel} /></section>;
}
