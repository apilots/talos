import { useEffect, useState } from "react";
import type { QuestionAnswer } from "@talos/sdk-browser";
import type { AppProtocol } from "@talos/sdk-core";
import { ChevronUp, Pencil, Send } from "lucide-react";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";

const SHORTCUT_LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";

interface QuestionPanelProps {
  params: AppProtocol.QuestionParams;
  disabled: boolean;
  error?: string;
  onCollapse?: () => void;
  onSubmit: (answer: QuestionAnswer) => void;
}

export function QuestionPanel({
  params,
  disabled,
  error,
  onCollapse,
  onSubmit,
}: QuestionPanelProps) {
  const { t } = useTranslation("chat");
  const [showOther, setShowOther] = useState(false);
  const [text, setText] = useState("");

  useEffect(() => {
    setShowOther(false);
    setText("");
  }, [params]);

  useEffect(() => {
    if (disabled || showOther || params.options.length === 0) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      const index = SHORTCUT_LETTERS.indexOf(event.key.toUpperCase());
      if (index >= 0 && index < params.options.length) {
        event.preventDefault();
        onSubmit({ type: "selectedOption", optionId: params.options[index].id });
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [disabled, showOther, params.options, onSubmit]);

  const lastShortcut =
    params.options.length >= 2 && params.options.length <= SHORTCUT_LETTERS.length
      ? SHORTCUT_LETTERS[params.options.length - 1]
      : undefined;

  return (
    <section className="px-5 pt-4 pb-3.5" data-user-action="question">
      <header className="mb-3 flex items-start justify-between gap-3">
        <div className="min-w-0">
          {params.header && params.header !== params.question ? (
            <p className="mb-0.5 text-xs font-medium text-muted">{params.header}</p>
          ) : null}
          <h3 className="text-[15px] font-semibold leading-snug text-ink">{params.question}</h3>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {lastShortcut ? (
            <span className="hidden text-xs text-muted sm:inline">
              {t("userActionDock.quickSelectHint", { last: lastShortcut })}
            </span>
          ) : null}
          {onCollapse ? (
            <button
              aria-label={t("userActionDock.collapse")}
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted transition hover:bg-hover hover:text-ink"
              onClick={onCollapse}
              type="button"
            >
              <span>{t("userActionDock.collapse")}</span>
              <ChevronUp size={13} />
            </button>
          ) : null}
        </div>
      </header>

      <div className="space-y-1">
        {params.options.map((option, index) => {
          const badge = SHORTCUT_LETTERS[index] ?? String(index + 1);
          return (
            <button
              className="group flex w-full items-start gap-3 rounded-xl px-2.5 py-2 text-left transition hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/30 disabled:cursor-not-allowed disabled:opacity-50"
              disabled={disabled}
              key={option.id}
              onClick={() => onSubmit({ type: "selectedOption", optionId: option.id })}
              type="button"
            >
              <span className="mt-0.5 inline-flex size-6 shrink-0 items-center justify-center rounded-md border border-border bg-surface text-xs font-medium text-muted transition group-hover:border-selectedBorder group-hover:text-ink">
                {badge}
              </span>
              <span className="min-w-0 flex-1">
                <span className="block text-sm font-medium leading-snug text-ink">{option.label}</span>
                {option.description ? (
                  <span className="mt-0.5 block text-xs leading-5 text-muted">{option.description}</span>
                ) : null}
              </span>
            </button>
          );
        })}

        {showOther ? (
          <div className="mt-2 flex items-center gap-2 pt-1">
            <Input
              aria-label={t("userActionOther")}
              autoFocus
              className="rounded-xl bg-background px-3.5 py-2 text-sm"
              disabled={disabled}
              onChange={(event) => setText(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && text.trim() && !disabled) {
                  event.preventDefault();
                  onSubmit({ type: "freeForm", text: text.trim() });
                }
              }}
              placeholder={t("userActionDock.otherPlaceholder")}
              value={text}
            />
            <Button
              aria-label={t("userActionSubmit")}
              className="shrink-0 rounded-xl px-3.5 py-2"
              disabled={disabled || !text.trim()}
              onClick={() => onSubmit({ type: "freeForm", text: text.trim() })}
              type="button"
            >
              <Send size={14} />
            </Button>
          </div>
        ) : (
          <button
            className="group flex w-full items-center gap-3 rounded-xl px-2.5 py-2 text-left text-muted transition hover:bg-hover hover:text-ink focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/30 disabled:cursor-not-allowed disabled:opacity-50"
            disabled={disabled}
            onClick={() => setShowOther(true)}
            type="button"
          >
            <span className="inline-flex size-6 shrink-0 items-center justify-center rounded-md border border-dashed border-border text-muted transition group-hover:border-selectedBorder group-hover:text-ink">
              <Pencil size={12} />
            </span>
            <span className="text-sm">{t("userActionOther")}</span>
          </button>
        )}
      </div>

      {error ? <p className="mt-2 text-xs text-danger" role="alert">{error}</p> : null}
    </section>
  );
}
