// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { AppProtocol } from "@talos/sdk-core";
import { i18n } from "@/shared/i18n/setup";
import { AgentProviderDetailsPanel } from "./AgentProviderDetailsPanel";

afterEach(cleanup);

describe("AgentProviderDetailsPanel", () => {
  it("omits account cards when the provider reports no accounts", () => {
    render(<AgentProviderDetailsPanel accounts={[]} models={[]} />);
    expect(screen.queryByText(i18n.getFixedT(null, "agents")("accountUsage"))).not.toBeInTheDocument();
  });

  it("renders one card per named account without a redundant anonymous card", () => {
    const status = { authentication: "authenticated", quota: null } as const;
    const accounts: AppProtocol.AgentProviderAccount[] = [
      { label: "DeepSeek", status: { ...status, billingMode: "apiKey" } },
      { label: "Google AI Ultra", status: { ...status, billingMode: "subscription" } },
    ];
    render(<AgentProviderDetailsPanel accounts={accounts} models={[]} />);
    const t = i18n.getFixedT(null, "agents");
    expect(screen.getByText("DeepSeek").parentElement).toHaveTextContent(t("billingMode.apiKey"));
    expect(screen.getByText("Google AI Ultra").parentElement).toHaveTextContent(t("billingMode.subscription"));
    expect(screen.queryByText(t("accountUsage"))).not.toBeInTheDocument();
    expect(screen.getByText(t("apiModeNoQuota"))).toBeInTheDocument();
    expect(screen.getByText(t("quotaUnsupported"))).toBeInTheDocument();
  });

  it("shows the two billing modes in Simplified Chinese when the active provider changes", async () => {
    const previous = i18n.language;
    try {
      await i18n.changeLanguage("zh-CN");
      const status: AppProtocol.AgentAccountStatus = {
        authentication: "authenticated",
        billingMode: "subscription",
        quota: null,
      };
      const { rerender } = render(<AgentProviderDetailsPanel accounts={[{ label: null, status }]} models={[]} />);
      expect(screen.getByText("官方订阅")).toBeInTheDocument();

      rerender(<AgentProviderDetailsPanel accounts={[{ label: null, status: { ...status, billingMode: "apiKey" } }]} models={[]} />);
      expect(screen.getByText("API 模式")).toBeInTheDocument();
      expect(screen.queryByText("官方订阅")).not.toBeInTheDocument();
    } finally {
      cleanup();
      await i18n.changeLanguage(previous);
    }
  });

  it("derives remaining percentage from used and limit when remaining and usedPercent are omitted", () => {
    const status: AppProtocol.AgentAccountStatus = {
      authentication: "authenticated",
      billingMode: "subscription",
      quota: [
        {
          state: "available",
          meters: [
            {
              window: "P7D",
              resetsAt: null,
              used: 75,
              limit: 100,
              remaining: null,
              unit: "requests",
              usedPercent: null,
            },
          ],
        },
        {
          state: "exhausted",
          meters: [
            {
              window: null,
              resetsAt: null,
              used: null,
              limit: null,
              remaining: null,
              unit: null,
              usedPercent: null,
            },
          ],
        },
      ],
    };

    render(<AgentProviderDetailsPanel accounts={[{ label: null, status }]} models={[]} />);

    expect(screen.getByText("Weekly limit")).toBeInTheDocument();
    expect(screen.getByText("25% left")).toBeInTheDocument();
    expect(screen.queryByText("#1")).not.toBeInTheDocument();
    expect(screen.queryByText("#2")).not.toBeInTheDocument();
  });

  it("renders named pools and disabled secondary windows cleanly", () => {
    const status: AppProtocol.AgentAccountStatus = {
      authentication: "authenticated",
      billingMode: "subscription",
      quota: [
        {
          name: "Claude and GPT models",
          state: "exhausted",
          meters: [
            {
              window: "weekly",
              resetsAt: null,
              used: 100,
              limit: 100,
              remaining: 0,
              unit: "percent",
              usedPercent: 100,
            },
            {
              window: "PT5H",
              resetsAt: null,
              used: null,
              limit: null,
              remaining: null,
              unit: null,
              usedPercent: null,
              disabled: true,
            },
          ],
        },
      ],
    };

    render(<AgentProviderDetailsPanel accounts={[{ label: null, status }]} models={[]} />);

    expect(screen.getByText("Claude and GPT models")).toBeInTheDocument();
    expect(screen.getByText("0% left")).toBeInTheDocument();
    expect(screen.getByText("5-hour limit")).toBeInTheDocument();
    expect(screen.getByText("Does not currently apply")).toBeInTheDocument();
  });

  it("omits reset countdown when resetsAt is already in the past", () => {
    const status: AppProtocol.AgentAccountStatus = {
      authentication: "authenticated",
      billingMode: "subscription",
      quota: [
        {
          state: "available",
          meters: [
            {
              window: "P7D",
              resetsAt: new Date(Date.now() - 5 * 60_000).toISOString(),
              used: 10,
              limit: 100,
              remaining: 90,
              unit: "percent",
              usedPercent: 10,
            },
          ],
        },
      ],
    };

    render(<AgentProviderDetailsPanel accounts={[{ label: null, status }]} models={[]} />);

    expect(screen.getByText("90% left")).toBeInTheDocument();
    expect(screen.queryByText(/Resets in/i)).not.toBeInTheDocument();
  });
});
