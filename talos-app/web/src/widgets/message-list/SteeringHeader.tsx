import { CornerDownRight, Ellipsis, Undo2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { createClientRequestId } from "@/shared/api/request-id";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/shared/ui/DropdownMenu";

export function useSteeringFeedback() {
  const [message, announce] = useState("");
  useEffect(() => {
    if (!message) return;
    const timer = window.setTimeout(() => announce(""), 3200);
    return () => window.clearTimeout(timer);
  }, [message]);
  return {
    announce,
    feedback: message ? (
      <div role="status" className="fixed inset-x-0 top-16 z-50 mx-auto w-fit max-w-[90vw] rounded-xl border border-border bg-card px-4 py-2 text-sm text-ink shadow-panel">{message}</div>
    ) : null,
  };
}

interface Props {
  sessionId: string;
  turnId: string;
  messageId: string;
  label: string;
  status: "pending" | "undelivered";
  announce: (message: string) => void;
}

export function SteeringHeader({ sessionId, turnId, messageId, label, status, announce }: Props) {
  const { t } = useTranslation("chat");
  const trigger = useRef<HTMLButtonElement>(null);
  const requestId = useRef<string | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const ended = status === "undelivered";
  const withdraw = async () => {
    if (busy || ended) return;
    setBusy(true);
    const button = trigger.current;
    const triggers = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-steering-action]"));
    const next = button && triggers[triggers.indexOf(button) + 1];
    try {
      requestId.current ??= createClientRequestId();
      const client = await getTalosClient({ sessionId });
      const { outcome } = await client.turns.withdrawInput({
        identity: { sessionId, turnId }, messageId, clientRequestId: requestId.current,
      });
      announce(t(outcome === "alreadyDelivered" ? "steeringDelivered" : outcome === "turnEnded" ? "steeringEnded" : "steeringWithdrawn"));
      if (document.activeElement === document.body || document.activeElement === button) {
        (next?.isConnected ? next : document.querySelector<HTMLElement>('[data-smoke="chat-composer-input"]'))?.focus({ preventScroll: true });
      }
    } catch (error) {
      announce(userVisibleErrorMessage(error, t("steeringFailed")));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mb-1 flex min-h-7 items-center justify-end gap-1.5 text-[13px] font-medium text-muted">
      <CornerDownRight size={15} aria-hidden />
      <span role="status">{t(ended ? "steeringEnded" : busy ? "steeringWithdrawing" : "steeringPending")}</span>
      {!ended && (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button type="button" ref={trigger} data-steering-action={messageId} disabled={busy}
              aria-label={t("steeringActions", { message: label.slice(0, 70) })}
              className="flex size-8 items-center justify-center rounded-md hover:bg-hover hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/25">
              <Ellipsis size={17} aria-hidden />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent side="top" align="end">
            <DropdownMenuItem disabled={busy} onSelect={() => void withdraw()}>
              <Undo2 size={15} />{t("steeringWithdraw")}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      )}
    </div>
  );
}
