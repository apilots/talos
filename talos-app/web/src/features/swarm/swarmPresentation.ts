import type { AppProtocol } from "@talos/sdk-browser";

export function isLiveSwarmStatus(status: AppProtocol.SwarmTaskStatus) {
  return status === "active" || status === "pendingConfirmation" || status === "cancelling";
}

export function pickPreferredSwarm(tasks: AppProtocol.SwarmTaskSnapshot[]) {
  return tasks.find(task => isLiveSwarmStatus(task.status)) ?? tasks[0];
}

type BadgeTone = "default" | "success" | "warning" | "danger";

export function swarmStatusTone(status: AppProtocol.SwarmTaskStatus): BadgeTone {
  switch (status) {
    case "active":
    case "completed":
      return "success";
    case "cancelling":
    case "pendingConfirmation":
      return "warning";
    case "failed":
      return "danger";
    case "cancelled":
      return "default";
  }
}
