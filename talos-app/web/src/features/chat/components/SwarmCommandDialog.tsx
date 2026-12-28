import { useTranslation } from "react-i18next";
import { Button } from "@/shared/ui/Button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/shared/ui/Dialog";

export function SwarmCommandDialog({ onChoose }: { onChoose: (choice?: "talos" | "provider") => void }) {
  const { t } = useTranslation("swarm");
  return (
    <Dialog open onOpenChange={open => { if (!open) onChoose(); }}>
      <DialogContent>
        <DialogTitle className="text-base font-semibold">{t("command.title")}</DialogTitle>
        <DialogDescription className="my-4 text-sm text-muted">{t("command.description")}</DialogDescription>
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={() => onChoose()}>{t("command.cancel")}</Button>
          <Button variant="secondary" onClick={() => onChoose("provider")}>{t("command.provider")}</Button>
          <Button onClick={() => onChoose("talos")}>{t("command.talos")}</Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
