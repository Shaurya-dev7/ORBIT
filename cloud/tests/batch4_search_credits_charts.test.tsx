import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { CommandSearchModal } from "../src/components/CommandSearchModal";
import { DashboardCharts } from "../src/components/DashboardCharts";
import {
  UsageCreditsView,
  formatLedgerTime,
  formatSignedUsd,
} from "../src/components/UsageCreditsView";
import type { TenantDashboardData } from "../src/lib/consoleApi";

describe("Batch 4: CommandSearchModal, UsageCreditsView & DashboardCharts", () => {
  it("renders CommandSearchModal with feature & workspace groups and excludes blog/docs body search", () => {
    const html = renderToStaticMarkup(
      <CommandSearchModal
        open={true}
        onClose={vi.fn()}
        onNavigate={vi.fn()}
        onToggleAdvancedMode={vi.fn()}
        workspaceItems={[
          {
            id: "proj_alpha",
            label: "Alpha Gateway",
            sub: "alpha-gateway",
            kind: "project",
            onSelect: vi.fn(),
          },
        ]}
      />,
    );

    expect(html).toContain('role="dialog"');
    expect(html).toContain("Navigate");
    expect(html).toContain("Quick actions &amp; features");
    expect(html).toContain("Configure Local .env Pass-Through");
    expect(html).toContain("Usage credits");
    expect(html).toContain("Projects");
    expect(html).toContain("Features &amp; workspace only");
  });

  it("formats negative credit amounts as -$0.0005 (never $-0.0005) and humanizes timestamps", () => {
    expect(formatSignedUsd(-500_000)).toBe("-$0.0005");
    expect(formatSignedUsd(500_000)).toBe("+$0.0005");
    expect(formatSignedUsd(0)).toBe("$0.0000");

    const formatted = formatLedgerTime("2026-12-27T15:03:57.1110272Z");
    expect(formatted).toContain("Dec 27, 2026");
    expect(formatted).not.toContain("T15:03:57");
  });

  it("renders UsageCreditsView with semantic pills, signed -$0.0005, and pagination over 15 rows", () => {
    const ledger = Array.from({ length: 18 }, (_, i) => ({
      entry_id: `e_${i}`,
      kind: i === 0 ? "usage_refund" : "usage_debit",
      amount_nano_usd: i === 0 ? 500_000 : -500_000,
      balance_after_nano_usd: 99_979_500_000 - i * 500_000,
      description: `POST /v1/chat/completions (#${i + 1})`,
      created_at: "2026-12-27T15:03:57.1110272Z",
    }));

    const html = renderToStaticMarkup(
      <UsageCreditsView
        balanceNanoUsd={99_979_500_000}
        ledger={ledger}
        checkoutTab="inr"
        onCheckoutTabChange={vi.fn()}
        checkoutMsg={null}
        busy={false}
        onStartRazorpay={vi.fn()}
        onStartDodo={vi.fn()}
        onOpenBilling={vi.fn()}
      />,
    );

    expect(html).toContain(">Usage credits</h1>");
    expect(html).toContain("-$0.0005");
    expect(html).toContain("+$0.0005");
    expect(html).not.toContain("$-0.0005");
    expect(html).not.toContain("usage_debit");
    expect(html).not.toContain("402 TENANT_CREDITS_EXHAUSTED");
    expect(html).toContain("Usage");
    expect(html).toContain("Refund");
    expect(html).toContain("Showing 1–15 of 18 entries");
    expect(html).toContain("1 / 2");
  });

  it("renders DashboardCharts with SVG gridlines, Y-axis ticks, and multi-segment fee breakdown without solid white bar", () => {
    const mockData = {
      kpis: {
        orbit_balance_nano_usd: 10_000_000_000,
        enforce_credits: true,
        approx_provider_bill_nano_usd: 0,
        estimated_saved_nano_usd: 0,
        tokens_in: 4000,
        tokens_out: 1800,
        tokens_cached: 0,
        tokens_exact_ratio: 1,
        loops_stopped: 0,
        pii_masked_count: 0,
        total_requests: 25,
        total_runs: 10,
        success_rate_pct: 100,
        p50_latency_ms: 120,
        crashes_recovered: 0,
        failovers_recovered: 0,
      },
      timeseries: [
        {
          bucket_ts: "2026-12-27T14:00:00Z",
          requests: 12,
          tokens_in: 2000,
          tokens_out: 900,
          tokens_cached: 0,
          approx_provider_bill_nano_usd: 0,
          orbit_deducted_nano_usd: 500_000,
          crashes_recovered: 0,
          failovers: 0,
          loops_stopped: 0,
          pii_masked: 0,
          outcome_unknown_paused: 0,
        },
        {
          bucket_ts: "2026-12-27T15:00:00Z",
          requests: 13,
          tokens_in: 2000,
          tokens_out: 900,
          tokens_cached: 0,
          approx_provider_bill_nano_usd: 0,
          orbit_deducted_nano_usd: 600_000,
          crashes_recovered: 0,
          failovers: 0,
          loops_stopped: 0,
          pii_masked: 0,
          outcome_unknown_paused: 0,
        },
      ],
      provider_key_stats: [],
      orbit_api_key_stats: [],
      model_bill_breakdown: [],
      incident_feed: [],
      project_summaries: [],
      ledger: [],
      orbit_deduction_breakdown: {
        gateway_calls: 700_000,
        durable_steps: 200_000,
        security_checks: 100_000,
        sandbox_compute: 50_000,
        storage_gb_day: 50_000,
      },
    } as unknown as TenantDashboardData;

    const html = renderToStaticMarkup(
      <DashboardCharts data={mockData} unit="coins" inrPerUsd={92.83} />,
    );

    expect(html).toContain('viewBox="0 0 460 168"');
    expect(html).toContain('stroke="var(--border-hairline)"');
    expect(html).toContain("orbitEmeraldBarGrad");
    expect(html).toContain("#10b981");
    expect(html).toContain("#e7dfd1");
    expect(html).toContain("#e0283a");
    expect(html).toContain("#2dd4bf");
    expect(html).toContain("#64748b");
    expect(html).not.toContain("background:#F5F6F8");
  });
});
