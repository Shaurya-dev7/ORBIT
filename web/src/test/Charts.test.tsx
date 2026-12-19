import { describe, expect, it } from "vitest";
import { render, screen } from "@testing-library/react";
import { LazyMotion, domAnimation } from "motion/react";
import { ProgressEtaBar } from "../components/ProgressEtaBar";
import { SpendVsSavedChart } from "../components/Charts";

describe("ProgressEtaBar & Charts", () => {
  it("shows honest Estimating... when etaMs is null", () => {
    render(
      <LazyMotion features={domAnimation} strict>
        <ProgressEtaBar
          progressPct={25}
          elapsedMs={3000}
          etaMs={null}
          status="running"
          completedTasks={1}
          totalTasks={4}
        />
      </LazyMotion>
    );

    expect(screen.getByText("1/4 tasks (25%)")).toBeInTheDocument();
    expect(screen.getByText(/Estimating/)).toBeInTheDocument();
  });

  it("formats known ETA cleanly", () => {
    render(
      <LazyMotion features={domAnimation} strict>
        <ProgressEtaBar
          progressPct={50}
          elapsedMs={4000}
          etaMs={12000}
          status="running"
          completedTasks={2}
          totalTasks={4}
        />
      </LazyMotion>
    );

    expect(screen.getByText("Elapsed 4s · ETA 12s")).toBeInTheDocument();
  });

  it("renders SpendVsSavedChart SVG with buckets", () => {
    render(
      <SpendVsSavedChart
        buckets={[
          {
            bucket_start: "2026-12-19T10:00:00Z",
            spent_nano_usd: 2000000,
            saved_nano_usd: 1000000,
            input_tokens: 1000,
            output_tokens: 500,
            tasks_completed: 2,
            tasks_failed: 0,
          },
          {
            bucket_start: "2026-12-19T11:00:00Z",
            spent_nano_usd: 1000000,
            saved_nano_usd: 3000000,
            input_tokens: 800,
            output_tokens: 400,
            tasks_completed: 3,
            tasks_failed: 0,
          },
        ]}
      />
    );

    expect(
      screen.getByRole("img", { name: "Spend vs Saved timeseries chart" })
    ).toBeInTheDocument();
  });
});
