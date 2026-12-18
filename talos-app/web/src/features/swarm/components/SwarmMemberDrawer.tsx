import type { AppProtocol, ModelInfo } from "@talos/sdk-browser";
import { Send } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { modelRefForKey, modelRefKey, modelSelectionForRef } from "@/features/chat";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { Select } from "@/shared/ui/Select";
import {
  useMessageSwarmMemberMutation,
  useSwitchSwarmMemberModelMutation,
} from "../hooks/useSwarmQueries";
import { canSwitchMemberModel } from "../swarmPresentation";

interface SwarmMemberDrawerProps {
  sessionId: string;
  swarmId: string;
  member: AppProtocol.SwarmMemberInfo;
  models: ReadonlyArray<ModelInfo>;
}

const NONE_MODEL = "__none__";

export function SwarmMemberDrawer({
  sessionId,
  swarmId,
  member,
  models,
}: SwarmMemberDrawerProps) {
  const { t } = useTranslation("swarm");
  const switchModelMutation = useSwitchSwarmMemberModelMutation(sessionId);
  const messageMutation = useMessageSwarmMemberMutation(sessionId);
  const [draft, setDraft] = useState("");
  const [sentConfirmation, setSentConfirmation] = useState(false);
  const actionError = messageMutation.error ?? switchModelMutation.error;
  const currentModelKey = member.modelSelection ? modelRefKey(member.modelSelection.modelRef) : "";
  const selectValue = currentModelKey || NONE_MODEL;
  const switchable = canSwitchMemberModel(member.activityState);
  const hasCurrentInCatalog = models.some(
    (model) => modelRefKey({ provider: model.provider, id: model.id }) === currentModelKey,
  );
  const modelOptions = [
    ...(!hasCurrentInCatalog
      ? [{ value: selectValue, label: member.modelSelection?.modelRef.id || "—" }]
      : []),
    ...models.map((model) => ({
      value: modelRefKey({ provider: model.provider, id: model.id }),
      label: model.name,
    })),
  ];

  return (
    <div
      data-member-drawer={member.memberName}
      className="space-y-2.5 border-t border-divider pt-2.5"
    >
      {actionError ? (
        <p role="alert" className="rounded-lg bg-danger/10 px-2.5 py-1.5 text-xs text-danger">
          {userVisibleErrorMessage(actionError, t("errors.actionFailed"))}
        </p>
      ) : null}

      <div className="space-y-1 text-[11px] text-muted">
        <span className="block">{t("members.modelLabel")}</span>
        <Select
          aria-label={`${t("members.modelLabel")} @${member.memberName}`}
          className="h-8 rounded-lg bg-surface px-2 text-xs"
          disabled={!switchable || switchModelMutation.isPending || models.length === 0}
          options={modelOptions}
          value={selectValue}
          onValueChange={(value) => {
            if (value === NONE_MODEL) return;
            const modelSelection = modelSelectionForRef([...models], modelRefForKey(value));
            if (modelSelection) {
              switchModelMutation.mutate({
                swarmId,
                memberName: member.memberName,
                modelSelection,
              });
            }
          }}
        />
      </div>

      {member.activityState !== "removed" ? (
        <form
          className="space-y-1"
          onSubmit={(event) => {
            event.preventDefault();
            const message = draft.trim();
            if (!message || messageMutation.isPending) return;
            setSentConfirmation(false);
            messageMutation.mutate(
              { swarmId, memberName: member.memberName, message },
              {
                onSuccess: () => {
                  setDraft("");
                  setSentConfirmation(true);
                },
              },
            );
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
              disabled={!draft.trim() || messageMutation.isPending}
            >
              <Send aria-hidden="true" size={12} />
              {messageMutation.isPending ? t("members.sendingDirect") : t("members.sendDirect")}
            </Button>
          </div>
        </form>
      ) : null}
    </div>
  );
}
