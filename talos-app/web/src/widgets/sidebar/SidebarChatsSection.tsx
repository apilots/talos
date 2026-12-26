import { useState } from "react";
import { useTranslation } from "react-i18next";

import { SessionPageEnd } from "./SessionPageEnd";
import { SidebarSectionHeader } from "./SidebarSectionHeader";
import { SidebarSessionRow, type SidebarSessionItem } from "./SidebarSessionRow";

interface SidebarChatsSectionProps {
  currentPath: string;
  sessions: SidebarSessionItem[];
  retry?: () => void;
  loadNext?: () => void;
  onSelectSession: (sessionId: string) => void;
  onDeleteSession: (session: SidebarSessionItem) => void;
  onTogglePinSession?: (sessionId: string, pinned: boolean) => Promise<void> | void;
  pendingPinSessionIds?: ReadonlySet<string>;
}

export function SidebarChatsSection({
  currentPath,
  sessions,
  loadNext,
  retry,
  onSelectSession,
  onDeleteSession,
  onTogglePinSession,
  pendingPinSessionIds,
}: SidebarChatsSectionProps) {
  const { t } = useTranslation(["sidebar", "common"]);
  const [open, setOpen] = useState(true);

  return (
    <section className="mt-6" data-sidebar-section="chats">
      <SidebarSectionHeader label={t("threads")} onToggle={() => setOpen((value) => !value)} open={open} />
      {open ? (
        <div className="mt-1 space-y-1">
          {sessions.map((session) => (
            <SidebarSessionRow
              currentPath={currentPath}
              key={session.id}
              onDeleteSession={onDeleteSession}
              onSelectSession={onSelectSession}
              onTogglePinSession={onTogglePinSession}
              pinPending={pendingPinSessionIds?.has(session.id) ?? false}
              session={session}
            />
          ))}
          <SessionPageEnd load={loadNext} retry={retry} />
        </div>
      ) : null}
    </section>
  );
}
