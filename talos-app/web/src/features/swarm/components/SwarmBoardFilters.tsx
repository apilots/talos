import { Radio, Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { Select } from "@/shared/ui/Select";
import { useSwarmSource } from "../source";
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

const ALL_OPTION = "__all__";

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

  const extendedFilters = !useSwarmSource().plainBoard;
  const kindOptions = [
    { value: ALL_OPTION, label: t("board.allKinds") },
    ...BOARD_POST_KINDS.map((kind) => ({ value: kind, label: t(`kind.${kind}`) })),
  ];
  const senderItems = [
    { value: ALL_OPTION, label: t("board.allSenders") },
    ...senderOptions.map((name) => ({ value: name, label: `@${name}` })),
  ];
  const recipientItems = [
    { value: ALL_OPTION, label: t("board.allRecipients") },
    ...recipientOptions.map((name) => ({ value: name, label: `@${name}` })),
  ];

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
        {extendedFilters && <Select
          aria-label={t("board.filterKind")}
          className="h-8 w-auto min-w-[112px] rounded-lg px-2 text-xs"
          options={kindOptions}
          value={kindFilter || ALL_OPTION}
          onValueChange={(value) => onKindChange(value === ALL_OPTION ? "" : value)}
        />}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {extendedFilters && <Select
          aria-label={t("board.filterSender")}
          className="h-8 w-auto min-w-[120px] rounded-lg px-2 text-xs"
          options={senderItems}
          value={sender || ALL_OPTION}
          onValueChange={(value) => onSenderChange(value === ALL_OPTION ? "" : value)}
        />}
        {extendedFilters && <Select
          aria-label={t("board.filterRecipient")}
          className="h-8 w-auto min-w-[128px] rounded-lg px-2 text-xs"
          options={recipientItems}
          value={recipient || ALL_OPTION}
          onValueChange={(value) => onRecipientChange(value === ALL_OPTION ? "" : value)}
        />}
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
