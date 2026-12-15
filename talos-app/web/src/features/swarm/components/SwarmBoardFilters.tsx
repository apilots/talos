import { Radio, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { BOARD_POST_KINDS } from "../swarmBoardHelpers";

interface SwarmBoardFiltersProps {
  searchQuery: string;
  kindFilter: string;
  sender: string;
  recipient: string;
  follow: boolean;
  senderOptions: ReadonlyArray<string>;
  recipientOptions: ReadonlyArray<string>;
  onSearchChange: (value: string) => void;
  onKindChange: (value: string) => void;
  onSenderChange: (value: string) => void;
  onRecipientChange: (value: string) => void;
  onToggleFollow: () => void;
}

export function SwarmBoardFilters({
  searchQuery,
  kindFilter,
  sender,
  recipient,
  follow,
  senderOptions,
  recipientOptions,
  onSearchChange,
  onKindChange,
  onSenderChange,
  onRecipientChange,
  onToggleFollow,
}: SwarmBoardFiltersProps) {
  const { t } = useTranslation("swarm");

  return (
    <div className="space-y-2 border-b border-divider px-4 py-2.5 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-[160px] flex-1">
          <Search aria-hidden="true" size={13} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted" />
          <Input
            aria-label={t("board.searchLabel")}
            className="h-8 pl-8 pr-2.5 text-xs"
            placeholder={t("board.searchPlaceholder")}
            value={searchQuery}
            onChange={(event) => onSearchChange(event.target.value)}
          />
        </div>
        <select
          aria-label={t("board.filterKind")}
          value={kindFilter}
          onChange={(event) => onKindChange(event.target.value)}
          className="h-8 rounded-lg border border-border bg-card px-2 text-xs text-ink"
        >
          <option value="">{t("board.allKinds")}</option>
          {BOARD_POST_KINDS.map((kind) => (
            <option key={kind} value={kind}>{t(`kind.${kind}`)}</option>
          ))}
        </select>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <select
          aria-label={t("board.filterSender")}
          value={sender}
          onChange={(event) => onSenderChange(event.target.value)}
          className="h-8 rounded-lg border border-border bg-card px-2 text-xs text-ink"
        >
          <option value="">{t("board.allSenders")}</option>
          {senderOptions.map((name) => (
            <option key={name} value={name}>@{name}</option>
          ))}
        </select>
        <select
          aria-label={t("board.filterRecipient")}
          value={recipient}
          onChange={(event) => onRecipientChange(event.target.value)}
          className="h-8 rounded-lg border border-border bg-card px-2 text-xs text-ink"
        >
          <option value="">{t("board.allRecipients")}</option>
          {recipientOptions.map((name) => (
            <option key={name} value={name}>@{name}</option>
          ))}
        </select>
        <Button
          type="button"
          variant={follow ? "primary" : "secondary"}
          aria-pressed={follow}
          className="ml-auto h-8 px-2.5 py-1 text-xs"
          onClick={onToggleFollow}
        >
          <Radio aria-hidden="true" size={12} />
          {follow ? t("board.following") : t("board.follow")}
        </Button>
      </div>
    </div>
  );
}
