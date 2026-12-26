import { Save } from "lucide-react";
import { useTranslation } from "react-i18next";

import { formatMemoryDate, useMemoryPage } from "../hooks/useMemoryPage";
import { Button } from "@/shared/ui/Button";
import {
  AgentWorkspaceDocumentBody,
  EditorModeSwitch,
  type EditorMode,
} from "@/features/workspace-docs";

export type MemoryPageState = ReturnType<typeof useMemoryPage>;

export function MemoryDailyDetail({
  canEdit,
  editorMode,
  memory,
  setEditorMode,
}: {
  canEdit: boolean;
  editorMode: EditorMode;
  memory: MemoryPageState;
  setEditorMode: (mode: EditorMode) => void;
}) {
  const { t } = useTranslation(["common", "memory"]);

  return (
    <div>
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="text-xs uppercase tracking-[0.22em] text-muted">{memory.selectedDate}</div>
          <h2 className="mt-2 font-display text-[24px] tracking-[-0.045em] text-ink">
            {memory.selectedDetail.version_token ? t("memory:editorTitle") : t("memory:newFileTitle")}
          </h2>
          <p className="mt-2 text-sm text-muted">
            {memory.selectedDetail.version_token
              ? t("memory:lastUpdated", { date: formatMemoryDate(memory.selectedDetail.updated_at) })
              : t("memory:newFileDetail")}
          </p>
        </div>
        {canEdit ? <MemorySaveControls editorMode={editorMode} memory={memory} setEditorMode={setEditorMode} /> : null}
      </div>
      {canEdit && editorMode === "edit" ? (
        <p className="mt-4 text-sm text-muted">{t("memory:documentFormatHint")}</p>
      ) : null}
      <AgentWorkspaceDocumentBody
        canEdit={canEdit}
        draft={memory.editorContent}
        editorMode={editorMode}
        emptyPreviewText={t("memory:emptyPreview")}
        onChangeDraft={memory.isSaving ? () => {} : memory.setEditorContent}
        previewText={memory.editorContent}
        saveError={memory.saveError}
      />
    </div>
  );
}

function MemorySaveControls({
  editorMode,
  memory,
  setEditorMode,
}: {
  editorMode: EditorMode;
  memory: MemoryPageState;
  setEditorMode: (mode: EditorMode) => void;
}) {
  const { t } = useTranslation(["common", "memory"]);

  return (
    <div className="flex items-center gap-3">
      <EditorModeSwitch mode={editorMode} setMode={setEditorMode} />
      {editorMode === "edit" ? (
        <Button disabled={!memory.isDirty || memory.isSaving || memory.isLoadingDetail} onClick={() => void memory.saveCurrent()} type="button">
          <Save size={16} />
          {memory.isSaving ? t("memory:saving") : t("common:save")}
        </Button>
      ) : null}
    </div>
  );
}
