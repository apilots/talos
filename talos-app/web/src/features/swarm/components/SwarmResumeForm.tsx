import type { SwarmMemberInfo, SwarmSummary } from "../view";
import { RotateCcw } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Badge } from "@/shared/ui/Badge";
import { Button } from "@/shared/ui/Button";
import { Textarea } from "@/shared/ui/Input";
import { useResumeSwarmMutation } from "../hooks/useSwarmQueries";
import { countActiveRosterMembers } from "../swarmPresentation";

interface SwarmResumeFormProps {
  sessionId: string;
  swarm: SwarmSummary;
  members: ReadonlyArray<SwarmMemberInfo>;
}

export function SwarmResumeForm({
  sessionId,
  swarm,
  members,
}: SwarmResumeFormProps) {
  const { t } = useTranslation("swarm");
  const resumeMutation = useResumeSwarmMutation(sessionId);
  const [objective, setObjective] = useState("");
  const standingCount = countActiveRosterMembers(members);

  return (
    <section className="rounded-xl border border-border bg-card p-3.5" data-swarm-resume-form="true">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="text-xs font-medium uppercase tracking-wide text-muted">
          {t("resume.title")}
        </h3>
        <Badge className="px-2 py-0.5 text-[10px] tabular-nums">
          {t("resume.standingCount", { count: standingCount })}
        </Badge>
      </div>
      <form
        className="mt-2.5 space-y-2.5"
        onSubmit={(event) => {
          event.preventDefault();
          const text = objective.trim();
          if (!text || resumeMutation.isPending) return;
          resumeMutation.mutate(
            { swarmId: swarm.swarmId, revision: swarm.revision, objective: text },
            {
              onSuccess: () => {
                setObjective("");
              },
            },
          );
        }}
      >
        <Textarea
          aria-label={t("resume.objectiveLabel")}
          rows={2}
          className="px-2.5 py-1.5 text-xs"
          placeholder={t("resume.objectivePlaceholder")}
          value={objective}
          onChange={(event) => setObjective(event.target.value)}
        />
        {resumeMutation.error ? (
          <p role="alert" className="text-xs text-danger">
            {userVisibleErrorMessage(resumeMutation.error, t("errors.actionFailed"))}
          </p>
        ) : null}
        <div className="flex justify-end">
          <Button
            type="submit"
            variant="secondary"
            className="h-7 px-2.5 py-1 text-xs"
            disabled={!objective.trim() || resumeMutation.isPending}
          >
            <RotateCcw aria-hidden="true" size={12} />
            {resumeMutation.isPending ? t("resume.submitting") : t("resume.submit")}
          </Button>
        </div>
      </form>
    </section>
  );
}
