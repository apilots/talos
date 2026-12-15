// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { UserFormParams } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { FormPanel } from "./FormPanel";

const FORM_PARAMS: UserFormParams = {
  title: "Deploy Config",
  description: "Configure rollout settings",
  fields: [
    {
      name: "email",
      label: "Contact Email",
      description: null,
      required: true,
      kind: { type: "text", minLength: 5, maxLength: 64, format: "email", default: null },
    },
    {
      name: "env",
      label: "Environment",
      description: null,
      required: true,
      kind: {
        type: "singleSelect",
        options: [
          { id: "staging", label: "Staging", description: null },
          { id: "prod", label: "Production", description: "Live traffic" },
        ],
        default: "staging",
      },
    },
    {
      name: "regions",
      label: "Regions",
      description: null,
      required: true,
      kind: {
        type: "multiSelect",
        options: [
          { id: "us", label: "US", description: null },
          { id: "eu", label: "EU", description: null },
          { id: "ap", label: "AP", description: null },
        ],
        minItems: 1,
        maxItems: 2,
        default: ["us"],
      },
    },
    {
      name: "dryRun",
      label: "Dry Run",
      description: null,
      required: false,
      kind: { type: "boolean", default: true },
    },
    {
      name: "replicas",
      label: "Replicas",
      description: null,
      required: true,
      kind: { type: "number", integer: true, minimum: 1, maximum: 5, default: 2 },
    },
  ],
};

describe("FormPanel", () => {
  afterEach(cleanup);

  it("validates required, format, range, and item limits inline before submitting", () => {
    const onSubmit = vi.fn();
    render(<FormPanel disabled={false} onSubmit={onSubmit} params={FORM_PARAMS} />);

    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByText("This field is required.")).toBeTruthy();

    fireEvent.change(screen.getByLabelText(/Contact Email/), { target: { value: "invalid" } });
    fireEvent.change(screen.getByLabelText(/Replicas/), { target: { value: "2.5" } });
    fireEvent.click(screen.getByRole("checkbox", { name: "EU" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "AP" }));
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByText("Enter a valid email address.")).toBeTruthy();
    expect(screen.getByText("Enter a whole number.")).toBeTruthy();
    expect(screen.getByText("Select at most 2 option(s).")).toBeTruthy();

    fireEvent.change(screen.getByLabelText(/Contact Email/), { target: { value: "ops@example.com" } });
    fireEvent.change(screen.getByLabelText(/Replicas/), { target: { value: "4" } });
    fireEvent.click(screen.getByRole("checkbox", { name: "AP" }));
    fireEvent.click(screen.getByRole("radio", { name: /Production/ }));
    fireEvent.click(screen.getByRole("switch", { name: /Dry Run/ }));
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));

    expect(onSubmit).toHaveBeenCalledWith({
      type: "submitted",
      values: {
        email: { type: "text", value: "ops@example.com" },
        env: { type: "single", value: "prod" },
        regions: { type: "multi", value: ["us", "eu"] },
        dryRun: { type: "boolean", value: false },
        replicas: { type: "number", value: 4 },
      },
    });
  });

  it("submits via Cmd/Ctrl+Enter, cancels on Cancel/Escape, and formats adaptive singleSelect controls", () => {
    const onSubmit = vi.fn();
    render(<FormPanel disabled={false} onSubmit={onSubmit} params={FORM_PARAMS} />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onSubmit).toHaveBeenCalledWith({ type: "cancelled" });

    onSubmit.mockClear();
    cleanup();
    const segmentedParams: UserFormParams = {
      title: "Rollout Strategy",
      description: null,
      fields: [
        {
          name: "strategy",
          label: "Rollout Strategy",
          description: null,
          required: true,
          kind: {
            type: "singleSelect",
            options: [
              { id: "canary", label: "Canary", description: null },
              { id: "bluegreen", label: "Blue/Green", description: null },
            ],
            default: "canary",
          },
        },
      ],
    };
    const { container } = render(<FormPanel disabled={false} onSubmit={onSubmit} params={segmentedParams} />);
    expect(screen.queryByText(/required$/)).toBeNull();
    const form = container.querySelector('[data-user-action="form"]')!;
    fireEvent.click(screen.getByRole("radio", { name: "Blue/Green" }));
    fireEvent.keyDown(form, { key: "Enter", ctrlKey: true });
    expect(onSubmit).toHaveBeenCalledWith({
      type: "submitted",
      values: { strategy: { type: "single", value: "bluegreen" } },
    });

    onSubmit.mockClear();
    fireEvent.keyDown(form, { key: "Escape" });
    expect(onSubmit).toHaveBeenCalledWith({ type: "cancelled" });
  });

  it("omits empty optional multiSelect even when minItems is set, while enforcing minItems when non-empty", () => {
    const onSubmit = vi.fn();
    const optionalMulti: UserFormParams = {
      title: "Optional Tags",
      description: null,
      fields: [
        {
          name: "tags",
          label: "Tags",
          description: null,
          required: false,
          kind: {
            type: "multiSelect",
            options: [
              { id: "a", label: "Alpha", description: null },
              { id: "b", label: "Beta", description: null },
            ],
            minItems: 2,
            maxItems: null,
            default: null,
          },
        },
      ],
    };

    render(<FormPanel disabled={false} onSubmit={onSubmit} params={optionalMulti} />);
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).toHaveBeenCalledWith({ type: "submitted", values: {} });

    onSubmit.mockClear();
    fireEvent.click(screen.getByRole("checkbox", { name: "Alpha" }));
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByText("Select at least 2 option(s).")).toBeTruthy();
  });

  it("validates uri, date, dateTime, decimal numbers, and described multiSelect rows", () => {
    const onSubmit = vi.fn();
    const extendedParams: UserFormParams = {
      title: "Extended Fields",
      description: null,
      fields: [
        {
          name: "webhook",
          label: "Webhook URI",
          description: null,
          required: true,
          kind: { type: "text", minLength: null, maxLength: 100, format: "uri", default: null },
        },
        {
          name: "date",
          label: "Start Date",
          description: null,
          required: true,
          kind: { type: "text", minLength: null, maxLength: null, format: "date", default: null },
        },
        {
          name: "timestamp",
          label: "Cutover Time",
          description: null,
          required: true,
          kind: { type: "text", minLength: null, maxLength: null, format: "dateTime", default: null },
        },
        {
          name: "weight",
          label: "Traffic Weight",
          description: null,
          required: true,
          kind: { type: "number", integer: false, minimum: 0.1, maximum: 1.0, default: 0.25 },
        },
        {
          name: "checks",
          label: "Safety Checks",
          description: null,
          required: true,
          kind: {
            type: "multiSelect",
            options: [
              { id: "canary", label: "Canary Gate", description: "Check 5xx error rate" },
              { id: "latency", label: "Latency SLO", description: "Check p99 under 200ms" },
            ],
            minItems: 1,
            maxItems: 2,
            default: null,
          },
        },
      ],
    };

    render(<FormPanel disabled={false} onSubmit={onSubmit} params={extendedParams} />);
    fireEvent.change(screen.getByLabelText(/Webhook URI/), { target: { value: "not-a-uri" } });
    fireEvent.change(screen.getByLabelText(/Start Date/), { target: { value: "15-12-2026" } });
    fireEvent.change(screen.getByLabelText(/Cutover Time/), { target: { value: "tomorrow" } });
    fireEvent.change(screen.getByLabelText(/Traffic Weight/), { target: { value: "1.5" } });
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));

    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByText("Enter a valid URI.")).toBeTruthy();
    expect(screen.getByText("This field is required.")).toBeTruthy();
    expect(screen.getByText(/ISO 8601 date-time/)).toBeTruthy();
    expect(screen.getByText("Must be at most 1.")).toBeTruthy();

    fireEvent.change(screen.getByLabelText(/Webhook URI/), { target: { value: "https://hooks.talos.dev/ok" } });
    fireEvent.change(screen.getByLabelText(/Start Date/), { target: { value: "2026-12-20" } });
    fireEvent.change(screen.getByLabelText(/Cutover Time/), { target: { value: "2026-12-20T10:00:00Z" } });
    fireEvent.change(screen.getByLabelText(/Traffic Weight/), { target: { value: "0.5" } });
    fireEvent.click(screen.getByRole("checkbox", { name: /Canary Gate/ }));
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));

    expect(onSubmit).toHaveBeenCalledWith({
      type: "submitted",
      values: {
        webhook: { type: "text", value: "https://hooks.talos.dev/ok" },
        date: { type: "text", value: "2026-12-20" },
        timestamp: { type: "text", value: "2026-12-20T10:00:00Z" },
        weight: { type: "number", value: 0.5 },
        checks: { type: "multi", value: ["canary"] },
      },
    });
  });
});
