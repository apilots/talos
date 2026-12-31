import { ArrowDown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/shared/ui/Button";

export function ScrollToBottomButton({ onClick }: { onClick: () => void }) {
  const { t } = useTranslation("chat");
  return (
    <div className="relative h-0 shrink-0">
      <Button type="button" variant="secondary" aria-label={t("scrollToBottom")} title={t("scrollToBottom")}
        className="absolute bottom-1 left-1/2 z-10 size-9 -translate-x-1/2 rounded-full p-0 shadow-sm"
        onClick={onClick}>
        <ArrowDown aria-hidden="true" size={18} />
      </Button>
    </div>
  );
}
