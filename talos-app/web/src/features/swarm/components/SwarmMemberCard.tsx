import type { AppProtocol, ModelInfo } from "@talos/sdk-browser";
import { Eye, Send, ShieldAlert } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { modelRefForKey, modelRefKey, modelSelectionForRef } from "@/features/chat";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { canSwitchMemberModel, memberActivityTone } from "../swarmPresentation";

interface SwarmMemberCardProps {
  member: AppProtocol.SwarmMemberInfo;
  models: ReadonlyArray<ModelInfo>;
  switchingModel: boolean;
  sendingMessage: boolean;
  sentConfirmation: boolean;
  onSwitchModel: (selection: AppProtocol.ModelSelection) => void;
  onSendMessage: (message: string, onDone: () => void) => void;
  onInspect: () => void;
}

export function SwarmMemberCard({
  member,
  models,
  switchingModel,
  sendingMessage,
  sentConfirmation,
  onSwitchModel,
  onSendMessage,
  onInspect,
}: SwarmMemberCardProps) {
  const { t } = useTranslation("swarm");
  const [draft, setDraft] = useState("");
  const currentModelKey = member.modelSelection ? modelRefKey(member.modelSelection.modelRef) : "";
  const switchable = canSwitchMemberModel(member.activityState);
  const hasCurrentInCatalog = models.some(
    (model) => modelRefKey({ provider: model.provider, id: model.id }) === currentModelKey,
  );

  return (
    <article
      data-swarm-member={member.memberName}
      className="space-y-2.5 rounded-xl border border-border bg-card p-3"
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-mono text-sm font-semibold text-ink">@{member.memberName}</span>
        <Badge className="px-1.5 py-0 text-[10px]">{t(`role.${member.role}`)}</Badge>
        <Badge className="px-1.5 py-0 text-[10px]">{t(`workspace.${member.workspaceMode}`)}</Badge>
        <Badge tone={memberActivityTone(member.activityState)} className="px-1.5 py-0 text-[10px]">
          {t(`activity.${member.activityState}`)}
        </Badge>
        <span className="ml-auto font-mono text-[11px] text-muted tabular-nums">
          {member.lastPostSeq > 0 ? t("members.lastPost", { seq: member.lastPostSeq }) : t("members.noPostYet")}
        </span>
      </div>
      {member.pauseReason ? <p className="text-[11px] text-warning">{member.pauseReason}</p> : null}
      {member.ownedPaths.length > 0 ? (
        <p className="truncate font-mono text-[11px] text-muted">
          {t("overview.ownedPaths")}: {member.ownedPaths.join(", ")}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <select
          aria-label={`${t("members.modelLabel")} @${member.memberName}`}
          className="h-8 min-w-0 flex-1 rounded-lg border border-border bg-surface px-2 text-xs text-ink disabled:opacity-55"
          disabled={!switchable || switchingModel || models.length === 0}
          title={switchable ? t("members.modelLabel") : t("members.modelSwitchLocked")}
          value={currentModelKey}
          onChange={(event) => {
            const selection = modelSelectionForRef([...models], modelRefForKey(event.target.value));
            if (selection) onSwitchModel(selection);
          }}
        >
          {!hasCurrentInCatalog ? (
            <option value={currentModelKey}>{member.modelSelection?.modelRef.id || "—"}</option>
          ) : null}
          {models.map((model) => {
            const value = modelRefKey({ provider: model.provider, id: model.id });
            return <option key={value} value={value}>{model.name}</option>;
          })}
        </select>
        <Button
          type="button"
          variant={member.activityState === "pausedApproval" ? "primary" : "secondary"}
          className="h-8 shrink-0 px-2.5 py-1 text-xs"
          onClick={onInspect}
        >
          {member.activityState === "pausedApproval" ? (
            <><ShieldAlert aria-hidden="true" size={12} />{t("members.resolveApproval")}</>
          ) : (
            <><Eye aria-hidden="true" size={12} />{t("members.viewTranscript")}</>
          )}
        </Button>
      </div>
      {member.activityState !== "removed" ? (
        <form
          className="space-y-1 border-t border-divider pt-2"
          onSubmit={(event) => {
            event.preventDefault();
            const text = draft.trim();
            if (!text || sendingMessage) return;
            onSendMessage(text, () => setDraft(""));
          }}
        >
          <div className="flex items-center justify-between text-[11px] text-muted">
            <span>{t("members.directMessageHint")}</span>
            {sentConfirmation ? (
              <span role="status" className="text-success">
                {t("members.directSent", { member: member.memberName })}
              </span>
            ) : null}
          </div>
          <div className="flex items-center gap-1.5">
            <Input
              aria-label={`${t("members.directMessage")} @${member.memberName}`}
              className="h-8 px-2.5 py-1 text-xs"
              placeholder={t("members.directMessagePlaceholder", { member: member.memberName })}
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
            />
            <Button
              type="submit"
              variant="secondary"
              className="h-8 shrink-0 px-2.5 py-1 text-xs"
              disabled={!draft.trim() || sendingMessage}
            >
              <Send aria-hidden="true" size={12} />
              {sendingMessage ? t("members.sendingDirect") : t("members.sendDirect")}
            </Button>
          </div>
        </form>
      ) : null}
    </article>
  );
}
