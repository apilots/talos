import { cn } from "@/shared/lib/cn";
import { selectionClasses } from "@/shared/ui/controlStyles";
import { useTranslation } from "react-i18next";

import { Textarea } from "@/shared/ui/Input";
import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";

export type EditorMode = "preview" | "edit";

export function EditorModeSwitch({
  mode,
  setMode,
}: {
  mode: EditorMode;
  setMode: (mode: EditorMode) => void;
}) {
  const { t } = useTranslation("common");

  return (
    <div className="flex items-center gap-2 rounded-[var(--radius-control)] border border-border/70 bg-surface/50 p-1">
      <button
        className={[
          "rounded-[var(--radius-control)] px-2.5 py-1 text-xs transition",
          mode === "preview" ? selectionClasses.selected : selectionClasses.idle,
        ].join(" ")}
        aria-pressed={mode === "preview"}
        onClick={() => setMode("preview")}
        type="button"
      >
        {t("preview")}
      </button>
      <button
        className={[
          "rounded-[var(--radius-control)] px-2.5 py-1 text-xs transition",
          mode === "edit" ? selectionClasses.selected : selectionClasses.idle,
        ].join(" ")}
        aria-pressed={mode === "edit"}
        onClick={() => setMode("edit")}
        type="button"
      >
        {t("edit")}
      </button>
    </div>
  );
}

export function MarkdownPreview({ text, emptyText, className }: { text: string; emptyText: string; className?: string }) {
  return (
    <div className={cn("mt-4 rounded-[var(--radius-panel)] border border-border/70 bg-surface/35 p-5", className)}>
      {text.trim() ? (
        <MarkdownRenderer hideMetadata className="markdown-body prose prose-sm max-w-none" text={text} />
      ) : (
        <div className="text-sm text-muted">{emptyText}</div>
      )}
    </div>
  );
}

export function AgentWorkspaceDocumentBody({
  canEdit,
  editorMode,
  draft,
  previewText,
  emptyPreviewText,
  saveError,
  onChangeDraft,
}: {
  canEdit: boolean;
  editorMode: EditorMode;
  draft: string;
  previewText: string;
  emptyPreviewText: string;
  saveError: string | null | undefined;
  onChangeDraft: (next: string) => void;
}) {
  return (
    <>
      {editorMode === "edit" && canEdit ? (
        <Textarea
          className="mt-4 min-h-[440px] rounded-[var(--radius-panel)] border-border/70 bg-surface/[0.72] font-mono text-sm leading-6 shadow-none"
          onChange={(event) => onChangeDraft(event.target.value)}
          value={draft}
        />
      ) : (
        <MarkdownPreview emptyText={emptyPreviewText} text={previewText} />
      )}
      {saveError ? (
        <div className="mt-3 rounded-[var(--radius-control)] border border-danger/20 bg-danger/5 px-3 py-2 text-sm text-danger">
          {saveError}
        </div>
      ) : null}
    </>
  );
}
