import type { AppProtocol, ModelInfo } from "@talos/sdk-browser";
import { Send } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { modelRefForKey, modelRefKey, modelSelectionForRef } from "@/features/chat";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { canSwitchMemberModel } from "../swarmPresentation";

interface SwarmMemberDrawerProps {
  member: AppProtocol.SwarmMemberInfo;
  models: ReadonlyArray<ModelInfo>;
  switchingModel: boolean;
  sendingMessage: boolean;
  sentConfirmation: boolean;
  onSwitchModel: (selection: AppProtocol.ModelSelection) => void;
  onSendMessage: (message: string, onDone: () => void) => void;
}

export function SwarmMemberDrawer({
  member,
  models,
  switchingModel,
  sendingMessage,
  sentConfirmation,
  onSwitchModel,
  onSendMessage,
}: SwarmMemberDrawerProps) {
  const { t } = useTranslation("swarm");
  const [draft, setDraft] = useState("");
  const currentModelKey = member.modelSelection ? modelRefKey(member.modelSelection.modelRef) : "";
  const switchable = canSwitchMemberModel(member.activityState);
  const hasCurrentInCatalog = models.some(
    (model) => modelRefKey({ provider: model.provider, id: model.id }) === currentModelKey,
  );

  return (
    <div
      data-member-drawer={member.memberName}
      className="space-y-2.5 border-t border-divider pt-2.5"
    >
      <label className="block space-y-1 text-[11px] text-muted">
        <span>{t("members.modelLabel")}</span>
        <select
          aria-label={`${t("members.modelLabel")} @${member.memberName}`}
          className="h-8 w-full rounded-lg border border-border bg-surface px-2 text-xs text-ink disabled:opacity-55"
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
      </label>

      {member.activityState !== "removed" ? (
        <form
          className="space-y-1"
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
    </div>
  );
}
