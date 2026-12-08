import { skipToken, useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";

type Placement = AppProtocol.GitPlacement;
export type ComposerGitDraft = { owner: string; placement?: Placement };

export function useComposerGitPlacement({
  scope, nodeId, projectId, enabled, draft,
}: {
  scope: string;
  nodeId?: string;
  projectId?: string;
  enabled: boolean;
  draft: { value?: ComposerGitDraft; onChange: (value?: ComposerGitDraft) => void };
}) {
  const { t } = useTranslation("chat");
  const query = useQuery<AppProtocol.GitCheckoutResponse>({
    queryKey: ["talos", scope, "git-checkout", "project", nodeId, projectId] as const,
    queryFn: projectId
      ? async () => (await getTalosClient({ nodeId, readOnly: true }))
        .fs.gitCheckout({ source: { kind: "project", projectId } })
      : skipToken,
    retry: false,
    enabled: enabled && Boolean(projectId),
  });
  const current = draft.value;
  const placement = projectId && current?.owner === projectId ? current.placement : undefined;
  const error = enabled ? query.error : null;
  const context = enabled && !error ? query.data?.checkout : undefined;
  return {
    settings: context && projectId ? {
      context, placement,
      onChange: (placement?: Placement) => draft.onChange({ owner: projectId, placement }),
    } : undefined,
    errorMessage: error ? apiErrorMessage(userVisibleError(error, t("gitSettings.readFailed"))) : undefined,
    requestPlacement: () => {
      if (placement && error) throw error;
      return placement;
    },
    clearSubmitted: () => draft.onChange(),
  };
}
