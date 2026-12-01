// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-core";
import { afterEach, expect, it } from "vitest";

import "@/shared/i18n/setup";
import { SessionActivityPresentation } from "./SessionActivityPresentation";

afterEach(cleanup);

it("renders provider plans, notices, exact usage and unknown compaction state independently", () => {
  const presentation: AppProtocol.AgentSessionPresentation = {
    plans: [{ planId: "plan", content: { type: "items", data: [{ content: "Review the work", priority: { type: "high" }, status: { type: "running" } }] } }],
    notices: [{ severity: { type: "warning" }, title: "External warning", description: "Review before continuing" }],
    compactions: [{ compactionId: "compaction", status: { type: "other", data: "provider-paused" }, summary: [{ type: "text", text: "Saved summary" }], error: null }],
    usage: { used: "18446744073709551615", size: null, cost: { amount: 0.125, currency: "credit" },
      tokens: { totalTokens: "18446744073709551615", inputTokens: null, outputTokens: "7", thoughtTokens: null, cachedReadTokens: null, cachedWriteTokens: "0" } },
  };
  render(<SessionActivityPresentation presentation={presentation} />);
  expect(screen.getByText("External warning")).toBeVisible();
  fireEvent.click(screen.getByText("Agent plan"));
  expect(screen.getByText("Review the work")).toBeVisible();
  expect(screen.getByText("Running · Priority: High")).toBeVisible();
  fireEvent.click(screen.getByText("External Agent usage"));
  expect(screen.getAllByText("18446744073709551615")).toHaveLength(2);
  expect(screen.getByText("0.125 credit")).toBeVisible();
  expect(screen.getByText("0")).toBeVisible();
  expect(screen.queryByText("Context capacity")).not.toBeInTheDocument();
  fireEvent.click(screen.getByText("Context compaction · provider-paused"));
  expect(screen.getByText("Saved summary")).toBeVisible();
  expect(screen.queryByText("Completed")).not.toBeInTheDocument();
});
