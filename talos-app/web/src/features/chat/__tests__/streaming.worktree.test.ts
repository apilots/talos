import { expect, it } from "vitest";
import { buildBlocksFromHistorySnapshot } from "../stream-events";
import { historyTextItem, sessionHistory } from "./streaming-fixtures";
import { buildSessionInputHistory } from "../session-input-history";

it("keeps the original user input as the only bubble on a worktree continuation", () => {
  const history = sessionHistory([
    historyTextItem("original", "user_input", "input", "Switch to checkout B"),
  ]);
  const [turn] = sessionHistory([
    historyTextItem("input", "user_input", "input", "Host continuation"),
    historyTextItem("final", "assistant_text", "final_answer", "Completed in checkout B"),
  ]).data;
  turn.identity.turnId = "turn_switch_123";
  for (const message of turn.result.result.messages) {
    message.turnId = turn.identity.turnId;
  }
  turn.result.result.messages[0].messageId = "msg_switch_123";
  history.data.push(turn);

  const built = buildBlocksFromHistorySnapshot(history);
  const original = [expect.objectContaining({ text: "Switch to checkout B" })];
  expect(buildSessionInputHistory(history, undefined).committed).toEqual(original);
  expect(built.inputItems).toEqual(original);
  expect(JSON.stringify(built.blocks)).toContain("Completed in checkout B");
  expect(JSON.stringify(built.blocks)).not.toContain("Host continuation");
});
