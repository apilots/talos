import { useState } from "react";
import { skipToken, useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { sessionCheckoutQuery } from "@/shared/api/session-checkout";

type Placement = AppProtocol.GitPlacement;
export type ComposerGitDraft = { owner: string; placement?: Placement };

export function useComposerGitPlacement({
  scope, nodeId, projectId, sessionId, enabled, disabled, draft, draftOwner,
}: {
  scope: string;
  nodeId?: string;
  projectId?: string;
  sessionId?: string;
  enabled: boolean;
  disabled?: boolean;
  draftOwner?: string;
  draft?: { value?: ComposerGitDraft; onChange: (value?: ComposerGitDraft) => void };
}) {
  const { t } = useTranslation("chat");
  const [staged, setStaged] = useState<ComposerGitDraft>();
  const owner = draftOwner ?? sessionId ?? projectId;
  const query = useQuery<AppProtocol.GitCheckoutResponse>({
    ...(sessionId ? sessionCheckoutQuery(scope, sessionId) : {
      queryKey: ["talos", scope, "git-checkout", "project", nodeId, projectId] as const,
      queryFn: projectId
        ? async () => (await getTalosClient({ nodeId, readOnly: true }))
          .fs.gitCheckout({ source: { kind: "project", projectId } })
        : skipToken,
      retry: false,
    }),
    enabled: enabled && Boolean(owner),
  });
  const current = draft ? draft.value : staged;
  const placement = owner && current?.owner === owner ? current.placement : undefined;
  const error = enabled ? query.error : null;
  const context = enabled && !error ? query.data?.checkout : undefined;
  const change = draft?.onChange ?? setStaged;
  return {
    settings: context && owner ? {
      context, placement, disabled, showCheckout: Boolean(sessionId),
      onChange: (placement?: Placement) => change({ owner, placement }),
    } : undefined,
    errorMessage: error ? apiErrorMessage(userVisibleError(error, t("gitSettings.readFailed"))) : undefined,
    requestPlacement: () => {
      if (placement && error) throw error;
      return placement;
    },
    clearSubmitted: () => {
      if (draft) draft.onChange();
      else setStaged((latest) => latest === current ? undefined : latest);
    },
  };
}
