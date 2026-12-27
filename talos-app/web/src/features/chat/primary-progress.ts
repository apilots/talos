import type { AppProtocol } from "@talos/sdk-core";

type Entry = { id: string; notice: AppProtocol.AgentSystemNotice };

// Pages are chronological. A reply can arrive in a different Turn from its handoff.
export function primaryProgress(history?: AppProtocol.SessionHistoryResponse) {
  const work = new Map<string, Entry>();
  const activity: Entry[] = [];
  const hidden = new Set<string>();
  for (const turn of history?.data ?? []) {
    for (const { event, eventId } of turn.notices) {
      if (event.type !== "systemNotice") continue;
      const { notice } = event.data;
      if (notice.content.type !== "primaryOutcome") continue;
      const { kind, requestId } = notice.content.data;
      if (kind !== "handoff" && kind !== "stopped") hidden.add(eventId);
      if (kind === "activity") {
        activity.push({ id: eventId, notice });
      } else if (requestId) {
        const previous = work.get(requestId);
        if (previous) hidden.add(previous.id);
        if (kind === "handoff") work.set(requestId, { id: eventId, notice });
        else work.delete(requestId);
      }
    }
  }
  return { work, activity, hidden };
}
