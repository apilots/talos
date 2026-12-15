import { useMutation, useQueryClient } from "@tanstack/react-query";
import { GitBranch, LoaderCircle, MoreHorizontal } from "lucide-react";
import { useRef } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";

import { generateSessionId } from "@/features/chat";
import { getTalosClient } from "@/shared/api/client";
import { sessionPath } from "@/shared/api/session-route";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/shared/ui/DropdownMenu";

export function ForkTurnAction({ sessionId, turnId, computerId, standalone = false }: {
  sessionId: string;
  turnId: string;
  computerId?: string;
  standalone?: boolean;
}) {
  const { t } = useTranslation("chat");
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const requestId = useRef<string | null>(null);
  const fork = useMutation({
    mutationFn: async () => {
      requestId.current ??= generateSessionId();
      const client = await getTalosClient({ sessionId, nodeId: computerId });
      return client.sessions.fork({ sessionId, atTurnId: turnId, requestId: requestId.current });
    },
    onSuccess: () => {
      requestId.current = null;
      void queryClient.invalidateQueries({
        queryKey: ["talos"],
        predicate: (query) => query.queryKey.includes("sessions"),
      });
    },
  });

  const branch = () => fork.mutate(undefined, {
    onSuccess: (child) => { void navigate(sessionPath(child.id, child.nodeId ?? computerId)); },
  });

  return <>
    {standalone ? (
      <button type="button" disabled={fork.isPending} onClick={branch}
        className="inline-flex h-7 items-center gap-1.5 rounded-md px-1.5 text-xs text-muted/75 hover:bg-hover hover:text-ink">
        {fork.isPending ? <LoaderCircle className="motion-safe:animate-spin" size={14} /> : <GitBranch size={14} />}
        {t("forkTurn")}
      </button>
    ) : <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          aria-label={t("turnMoreActions")}
          className="flex size-7 items-center justify-center rounded-md text-muted/75 transition-colors hover:bg-hover hover:text-ink focus:outline-none focus:ring-2 focus:ring-brand/25"
          disabled={fork.isPending}
          type="button"
        >
          {fork.isPending ? <LoaderCircle className="motion-safe:animate-spin" size={14} /> : <MoreHorizontal size={14} />}
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" side="bottom">
        <DropdownMenuItem onSelect={branch}>
          <GitBranch size={14} />{t("forkTurn")}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>}
    {fork.error ? <span className="text-xs text-muted" role="alert">{userVisibleErrorMessage(fork.error, t("forkTurnFailed"))}</span> : null}
  </>;
}
