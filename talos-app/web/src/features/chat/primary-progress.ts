import type { AppProtocol } from "@talos/sdk-core";

type Entry = { id: string; notice: AppProtocol.AgentSystemNotice };

// Pages are chronological. A reply can arrive in a different Turn from its handoff.
export function primaryProgress(history?: AppProtocol.SessionHistoryResponse) {
  const work = new Map<string, Entry>();
  const activity: Entry[] = [];
  const hidden = new Set<string>();
  const contacts = new Map<string, Set<string>>();
  for (const turn of history?.data ?? []) {
    for (const { event, eventId } of turn.notices) {
      if (event.type !== "systemNotice") continue;
      const { notice } = event.data;
      if (notice.content.type !== "primaryOutcome") continue;
      const { kind, requestId, fileIds, agentIds } = notice.content.data;
      if (kind === "handoff" || kind === "activity") {
        if (kind === "activity") activity.push({ id: eventId, notice });
        if (!requestId) {
          hidden.add(eventId);
          continue;
        }
        if (kind === "handoff") work.set(requestId, { id: eventId, notice });
        // Keep one stable chat entry through clarifications and subsequent local Work.
        const previous = contacts.get(requestId);
        if (previous) hidden.add(eventId);
        const participants = previous ?? new Set<string>();
        for (const id of agentIds) participants.add(id);
        contacts.set(requestId, participants);
      } else {
        if (requestId) work.delete(requestId);
        if (kind === "failed" || (kind === "reply" && !fileIds?.length)) hidden.add(eventId);
      }
    }
  }
  return { work, activity, hidden, contacts };
}
