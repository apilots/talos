import type { SwarmMemberInfo, SwarmSummary } from "../view";
import type { AppProtocol } from "@talos/sdk-browser";
import { ChevronDown, Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { Input } from "@/shared/ui/Input";
import { groupSwarmRoster } from "../swarmPresentation";
import { SwarmCoordinatorCard } from "./SwarmCoordinatorCard";
import { SwarmMemberCard } from "./SwarmMemberCard";
import { SwarmMemberTranscript } from "./SwarmMemberTranscript";

interface SwarmMembersTabProps {
  sessionId: string;
  swarmId: string;
  computerId: string;
  members: ReadonlyArray<SwarmMemberInfo>;
  swarm?: SwarmSummary;
  rootSession?: AppProtocol.SessionInfo;
  inspectedMemberName: string | null;
  focusedMemberName?: string | null;
  onInspectMember: (memberName: string | null) => void;
  onApprovalResolved?: () => void;
  onJumpToBoardSeq?: (seq: number) => void;
}

export function SwarmMembersTab({
  sessionId,
  swarmId,
  computerId,
  members,
  swarm,
  rootSession,
  inspectedMemberName,
  focusedMemberName,
  onInspectMember,
  onApprovalResolved,
  onJumpToBoardSeq,
}: SwarmMembersTabProps) {
  const { t } = useTranslation("swarm");
  const [searchQuery, setSearchQuery] = useState("");
  const [retiredOpen, setRetiredOpen] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!focusedMemberName) return;
    const focused = members.find((member) => member.memberName === focusedMemberName);
    if (focused?.activityState === "removed") setRetiredOpen(true);
    const el = Array.from(containerRef.current?.querySelectorAll<HTMLElement>("[data-swarm-member]") ?? [])
      .find((element) => element.dataset.swarmMember === focusedMemberName);
    if (el instanceof HTMLElement && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
    }
  }, [focusedMemberName, members]);

  const query = searchQuery.trim().toLowerCase();
  const filteredMembers = useMemo(() => {
    if (!query) return members;
    return members.filter((member) =>
      [
        member.memberName,
        member.role,
        member.activityState,
        member.modelSelection?.modelRef.id ?? "",
        ...member.ownedPaths,
      ]
        .join(" ")
        .toLowerCase()
        .includes(query),
    );
  }, [members, query]);


  const inspected = inspectedMemberName
    ? members.find((member) => member.memberName === inspectedMemberName)
    : undefined;
  if (inspected) {
    return (
      <SwarmMemberTranscript
        key={inspected.memberId}
        computerId={computerId}
        member={inspected}
        onApprovalResolved={onApprovalResolved}
        onBack={() => onInspectMember(null)}
        onJumpToBoardSeq={onJumpToBoardSeq}
        sessionId={sessionId}
      />
    );
  }

  const showCoordinator =
    !query ||
    [
      "coordinator",
      swarm?.objective ?? "",
      rootSession?.modelSelection?.modelRef.id ?? "",
    ]
      .join(" ")
      .toLowerCase()
      .includes(query);

  const groups = groupSwarmRoster(filteredMembers);

  return (
    <div ref={containerRef} className="space-y-4 overflow-y-auto p-4 text-xs text-ink">
      <div className="relative">
        <Search aria-hidden="true" size={13} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted" />
        <Input
          aria-label={t("members.searchLabel")}
          className="h-8 pl-8 pr-2.5 text-xs"
          placeholder={t("members.searchPlaceholder")}
          value={searchQuery}
          onChange={(event) => setSearchQuery(event.target.value)}
        />
      </div>

      {showCoordinator && swarm ? (
        <SwarmCoordinatorCard onJumpToBoardSeq={onJumpToBoardSeq} rootSession={rootSession} swarm={swarm} />
      ) : null}

      {groups.length === 0 ? (
        <p className="p-4 text-center text-xs text-muted">{t("members.empty")}</p>
      ) : (
        groups.map(({ key, items }) => {
          const isRetired = key === "retired";
          const expanded = !isRetired || retiredOpen;
          return (
            <section key={key} className="space-y-2" data-member-group={key}>
              {isRetired ? (
                <button
                  type="button"
                  aria-expanded={retiredOpen}
                  onClick={() => setRetiredOpen((prev) => !prev)}
                  className="flex w-full items-center gap-2 text-left text-[11px] font-medium uppercase tracking-wide text-muted hover:text-ink"
                >
                  <span>{t(`groups.${key}`)}</span>
                  <Badge className="px-1.5 py-0 text-[10px] tabular-nums">{items.length}</Badge>
                  <ChevronDown aria-hidden="true" size={13} className={retiredOpen ? "ml-auto rotate-180" : "ml-auto"} />
                </button>
              ) : (
                <h3 className="flex items-center gap-2 text-[11px] font-medium uppercase tracking-wide text-muted">
                  <span>{t(`groups.${key}`)}</span>
                  <Badge className="px-1.5 py-0 text-[10px] tabular-nums">{items.length}</Badge>
                </h3>
              )}
              {expanded ? (
                <div className="space-y-2">
                  {items.map((member) => (
                    <SwarmMemberCard
                      key={member.memberId}
                      focused={focusedMemberName === member.memberName}
                      member={member}
                      onInspect={() => onInspectMember(member.memberName)}
                      onJumpToBoardSeq={onJumpToBoardSeq}
                      sessionId={sessionId}
                      swarmId={swarmId}
                    />
                  ))}
                </div>
              ) : null}
            </section>
          );
        })
      )}
    </div>
  );
}
