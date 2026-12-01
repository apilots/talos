import { Check, ChevronDown, Cloud, Laptop } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/shared/ui/DropdownMenu";

export type ComposerComputerTarget = "local" | "cloudTalo";

export interface ComposerComputerPickerProps {
  target: ComposerComputerTarget;
  cloudAvailable: boolean;
  onChange: (target: ComposerComputerTarget) => void;
}

export function ComposerComputerPicker({ target, cloudAvailable, onChange }: ComposerComputerPickerProps) {
  const { t } = useTranslation("chat");
  const Icon = target === "local" ? Laptop : Cloud;
  const selectedLabel = t(`composerComputer.${target}`);
  return (
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <button
          aria-label={t("composerComputer.target", { name: selectedLabel })}
          className="inline-flex min-h-9 items-center gap-1.5 rounded-lg px-2 text-xs text-muted hover:bg-hover hover:text-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand"
          type="button"
        >
          <Icon aria-hidden="true" size={14} />
          <span>{selectedLabel}</span>
          <ChevronDown aria-hidden="true" size={12} />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent side="top" align="start" aria-label={t("composerComputer.label")}>
        <DropdownMenuItem onSelect={() => onChange("local")}>
          <Laptop aria-hidden="true" size={15} />
          <span className="flex-1">{t("composerComputer.local")}</span>
          {target === "local" ? <Check aria-hidden="true" size={14} /> : null}
        </DropdownMenuItem>
        <DropdownMenuItem disabled={!cloudAvailable} onSelect={() => onChange("cloudTalo")}>
          <Cloud aria-hidden="true" size={15} />
          <span className="flex-1">{t("composerComputer.cloudTalo")}</span>
          {target === "cloudTalo" ? <Check aria-hidden="true" size={14} /> : null}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
