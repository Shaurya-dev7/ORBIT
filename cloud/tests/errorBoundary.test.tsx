import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { AppErrorBoundary } from "../src/components/AppErrorBoundary";
import { scrubSensitiveText } from "../src/lib/errorTracking";

describe("Ticket 4: AppErrorBoundary & Error Scrubbing", () => {
  it("scrubs secrets and renders fallback UI state cleanly", () => {
    const scrubbed = scrubSensitiveText(
      "Failed with orb_live_secret123 and sk-ant-secret456 for user@example.com",
    );
    expect(scrubbed).not.toContain("orb_live_secret123");
    expect(scrubbed).not.toContain("sk-ant-secret456");
    expect(scrubbed).not.toContain("user@example.com");

    const html = renderToStaticMarkup(
      <AppErrorBoundary>
        <div>Healthy Portal</div>
      </AppErrorBoundary>,
    );
    expect(html).toContain("Healthy Portal");

    const derived = AppErrorBoundary.getDerivedStateFromError(new Error("Boom"));
    expect(derived.error?.message).toBe("Boom");
  });
});
