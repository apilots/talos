import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { sessionComputer } from "@/shared/api/computer-queries";
import { useLocation, useSearchParams } from "react-router-dom";
import { ArtifactCollection } from "@/features/artifacts";
import { useProductScope, useSelectedComputerId } from "@/features/computers";

export function ArtifactsPage() {
  const { t } = useTranslation("files");
  const [params] = useSearchParams();
  const selected = useSelectedComputerId();
  const scope = useProductScope();
  const location = useLocation();
  const client = useQueryClient();
  const sessionId = params.get("sessionId") || undefined;
  const nodeId = params.get("computerId")?.trim() || (sessionId ? sessionComputer(client, scope, sessionId) : selected);
  if (sessionId && !nodeId) return <p role="alert" className="p-6 text-sm text-muted">{t("missingComputer")}</p>;
  return <ArtifactCollection key={JSON.stringify([scope, nodeId, location.key])}
    nodeId={nodeId} sessionId={sessionId}
    projectId={params.get("projectId") || undefined} initialView={params.has("projectId") || params.get("view") === "artifacts"
      ? "artifacts" : params.get("view") === "attachments" ? "attachments" : "all"} />;
}
