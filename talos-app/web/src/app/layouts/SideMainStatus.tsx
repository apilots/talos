import { ArrowUpRight, Check, CircleAlert, CircleStop, MessageCircle, ShieldCheck } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/shared/store/app-store";
import { Badge } from "@/shared/ui/Badge";

/** Show only live outcomes observed while this Side is mounted. */
export function SideMainStatus({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation("chat");
  const pending = useAppStore(state => state.streams[sessionId]?.pendingUserAction);
  const streaming = useAppStore(state => state.streams[sessionId]?.isStreaming);
  const outcome = useAppStore(state => state.streams[sessionId]?.lastOutcome);
  const event = outcome && JSON.stringify([sessionId, outcome.turnId, outcome.eventSeq]);
  const previous = useRef({ sessionId, event });
  const [shown, setShown] = useState<string>();
  useEffect(() => {
    const last = previous.current;
    previous.current = { sessionId, event };
    if (last.sessionId !== sessionId || !event || streaming) {
      setShown(undefined);
    } else if (last.event !== event) {
      setShown(event);
    }
  }, [sessionId, event, streaming]);

  const waiting = pending?.state === "pending";
  const approval = waiting && (pending.params.type === "sandboxApproval" || pending.params.type === "externalPermission");
  const status = waiting ? approval ? "approval" : "reply" : !streaming && shown === event ? outcome?.status : undefined;
  if (!status) return null;
  const Icon = status === "approval" ? ShieldCheck : status === "reply" ? MessageCircle
    : status === "completed" ? Check : status === "failed" ? CircleAlert : CircleStop;
  const tone = status === "failed" ? "danger" : status === "approval" || status === "reply" ? "warning" : status === "completed" ? "success" : "default";
  return <div className="mb-2 flex justify-center">
    <button type="button" className="rounded-full focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand" onClick={() => {
      useAppStore.getState().requestMainConversation(sessionId);
    }}>
      <Badge tone={tone} className="gap-1.5 px-2.5 py-1 text-xs font-medium normal-case tracking-normal">
        <Icon size={13} aria-hidden="true" />
        {t(`sideChat.mainStatus.${status}`)}
        <ArrowUpRight size={12} aria-hidden="true" />
      </Badge>
    </button>
  </div>;
}
