import type { AppProtocol } from "@talos/sdk-browser";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useModelsQuery } from "@/features/chat";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import {
  useMessageSwarmMemberMutation,
  useSwitchSwarmMemberModelMutation,
} from "../hooks/useSwarmQueries";
import { groupSwarmMembers } from "../swarmPresentation";
import { SwarmMemberCard } from "./SwarmMemberCard";
import { SwarmMemberTranscript } from "./SwarmMemberTranscript";

interface SwarmMembersTabProps {
  sessionId: string;
  swarmId: string;
  computerId: string;
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
  inspectedMemberName: string | null;
  onInspectMember: (memberName: string | null) => void;
  onApprovalResolved?: () => void;
}

export function SwarmMembersTab({
  sessionId,
  swarmId,
  computerId,
  members,
  inspectedMemberName,
  onInspectMember,
  onApprovalResolved,
}: SwarmMembersTabProps) {
  const { t } = useTranslation("swarm");
  const { data: modelCatalog } = useModelsQuery(computerId);
  const messageMutation = useMessageSwarmMemberMutation(sessionId);
  const switchModelMutation = useSwitchSwarmMemberModelMutation(sessionId);
  const [lastSentTo, setLastSentTo] = useState<string | null>(null);

  const inspected = inspectedMemberName
    ? members.find((member) => member.memberName === inspectedMemberName)
    : undefined;
  if (inspected) {
    return (
      <SwarmMemberTranscript
        computerId={computerId}
        member={inspected}
        onApprovalResolved={onApprovalResolved}
        onBack={() => onInspectMember(null)}
      />
    );
  }

  const groups = groupSwarmMembers(members);
  const models = modelCatalog?.models ?? [];

  if (groups.length === 0) {
    return <p className="p-6 text-center text-xs text-muted">{t("members.empty")}</p>;
  }

  return (
    <div className="space-y-4 overflow-y-auto p-4 text-xs text-ink">
      {messageMutation.error || switchModelMutation.error ? (
        <p role="alert" className="rounded-lg bg-danger/10 px-3 py-2 text-xs text-danger">
          {userVisibleErrorMessage(
            messageMutation.error ?? switchModelMutation.error,
            t("errors.actionFailed"),
          )}
        </p>
      ) : null}
      {groups.map(({ key, items }) => (
        <section key={key} className="space-y-2">
          <h3 className="text-[11px] font-medium uppercase tracking-wide text-muted">
            {t(`groups.${key}`)} ({items.length})
          </h3>
          {items.map((member) => (
            <SwarmMemberCard
              key={member.memberName}
              member={member}
              models={models}
              onInspect={() => onInspectMember(member.memberName)}
              onSendMessage={(message, onDone) => {
                messageMutation.mutate(
                  { swarmId, memberName: member.memberName, message },
                  {
                    onSuccess: () => {
                      onDone();
                      setLastSentTo(member.memberName);
                    },
                  },
                );
              }}
              onSwitchModel={(modelSelection) =>
                switchModelMutation.mutate({
                  swarmId,
                  memberName: member.memberName,
                  modelSelection,
                })
              }
              sendingMessage={messageMutation.isPending}
              sentConfirmation={lastSentTo === member.memberName}
              switchingModel={switchModelMutation.isPending}
            />
          ))}
        </section>
      ))}
    </div>
  );
}
