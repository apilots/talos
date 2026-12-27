import { useState } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { buildBlocksFromHistorySnapshot, useSessionHistoryQuery } from "@/features/chat";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Dialog, DialogContent, DialogTitle } from "@/shared/ui/Dialog";
import { MessageList } from "@/widgets/message-list/MessageList";

export function AgentArchive({ sessionIds, nodeId }: { sessionIds: string[]; nodeId: string }) {
  const { t } = useTranslation("agents");
  const [selected, setSelected] = useState<string>();
  if (!sessionIds.length) return null;
  return <details className="border-t border-divider pt-4 text-xs">
    <summary className="cursor-pointer text-muted">{t("inheritedHistory")}</summary>
    {sessionIds.map(id => <button key={id} type="button" className="block w-full truncate py-2 text-left hover:underline" onClick={() => setSelected(id)}>{id}</button>)}
    {selected && sessionIds.includes(selected) ? <Dialog open onOpenChange={open => { if (!open) setSelected(undefined); }}>
      <DialogContent aria-describedby={undefined} className="max-h-[85vh] max-w-2xl overflow-auto">
        <div className="mb-4 flex items-center justify-between">
          <DialogTitle className="min-w-0 truncate text-base font-semibold">{selected}</DialogTitle>
          <button aria-label={t("close")} className="agent-control" onClick={() => setSelected(undefined)} type="button"><X aria-hidden size={16} /></button>
        </div>
        <ArchiveHistory sessionId={selected} nodeId={nodeId} />
      </DialogContent>
    </Dialog> : null}
  </details>;
}

function ArchiveHistory({ sessionId, nodeId }: { sessionId: string; nodeId: string }) {
  const { t } = useTranslation("agents");
  const history = useSessionHistoryQuery(sessionId, true, nodeId);
  const error = history.error ?? history.olderPageError;
  if (history.isPending) return <p role="status">{t("loading")}</p>;
  return <>
    {error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(error, t("sessionsFailed"))}</p> : null}
    {history.hasNextPage ? <button className="mb-3 text-xs text-muted underline" disabled={history.isFetching} onClick={() => void history.fetchNextPage()} type="button">{t("loadMore")}</button> : null}
    {history.data ? <MessageList blocks={buildBlocksFromHistorySnapshot(history.data).blocks} presentation="agent" emptyTitle={t("noArchiveMessages")} emptyDetail="" /> : null}
  </>;
}
