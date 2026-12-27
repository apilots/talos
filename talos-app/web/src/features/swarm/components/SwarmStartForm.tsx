import type { SwarmSummary } from "../view";
import { Network } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { useSwarmSource } from "../source";
import { Input, Textarea } from "@/shared/ui/Input";
import { useStartSwarmMutation } from "../hooks/useSwarmQueries";

interface SwarmStartFormProps {
  sessionId: string;
  loadError?: unknown;
  onStarted: (swarm: SwarmSummary) => void;
  onCancel?: () => void;
}

export function SwarmStartForm({ sessionId, loadError, onStarted, onCancel }: SwarmStartFormProps) {
  const { t } = useTranslation("swarm");
  const configurable = !useSwarmSource().objectiveOnly;
  const startMutation = useStartSwarmMutation(sessionId);
  const [objective, setObjective] = useState("");
  const [maxConcurrency, setMaxConcurrency] = useState("4");

  return (
    <div className="flex h-full flex-col overflow-y-auto p-5 text-sm text-ink">
      <div className="flex items-center gap-2">
        <Network aria-hidden="true" className="text-brand" size={18} />
        <h2 className="font-semibold">{t("start.emptyTitle")}</h2>
      </div>
      <p className="mt-1.5 text-xs leading-5 text-muted">{t("start.emptyDetail")}</p>
      {loadError ? (
        <p role="alert" className="mt-3 text-xs text-danger">
          {userVisibleErrorMessage(loadError, t("errors.loadFailed"))}
        </p>
      ) : null}
      <form
        className="mt-4 space-y-3 rounded-xl border border-border bg-card p-4"
        onSubmit={(event) => {
          event.preventDefault();
          const text = objective.trim();
          if (!text || startMutation.isPending) return;
          const parsed = Number.parseInt(maxConcurrency, 10);
          startMutation.mutate(
            { objective: text, maxConcurrency: configurable ? (Number.isFinite(parsed) && parsed > 0 ? parsed : 4) : null },
            {
              onSuccess: (response) => {
                setObjective("");
                onStarted(response.swarm);
              },
            },
          );
        }}
      >
        <label className="block space-y-1 text-xs">
          <span className="font-medium text-ink">{t("start.objectiveLabel")}</span>
          <Textarea
            rows={3}
            className="px-3 py-2 text-xs"
            placeholder={t("start.objectivePlaceholder")}
            value={objective}
            onChange={(event) => setObjective(event.target.value)}
          />
        </label>
        {configurable && <label className="block space-y-1 text-xs">
          <span className="font-medium text-ink">{t("start.maxConcurrencyLabel")}</span>
          <Input
            type="number"
            min={1}
            max={12}
            className="h-8 w-24 px-2.5 py-1 text-xs"
            value={maxConcurrency}
            onChange={(event) => setMaxConcurrency(event.target.value)}
          />
        </label>}
        {startMutation.error ? (
          <p role="alert" className="text-xs text-danger">
            {userVisibleErrorMessage(startMutation.error, t("errors.actionFailed"))}
          </p>
        ) : null}
        <div className="flex flex-wrap items-center gap-2">
          <Button type="submit" className="h-8 px-3 py-1 text-xs" disabled={!objective.trim() || startMutation.isPending}>
            {startMutation.isPending ? t("start.starting") : t("start.submit")}
          </Button>
          {onCancel ? (
            <Button type="button" variant="ghost" className="h-8 px-3 py-1 text-xs" onClick={onCancel}>
              {t("start.cancel")}
            </Button>
          ) : null}
        </div>
      </form>
    </div>
  );
}
