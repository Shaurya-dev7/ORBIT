import React from "react";
import { reportClientError, scrubSensitiveText } from "../lib/errorTracking";

interface AppErrorBoundaryProps {
  children: React.ReactNode;
}

interface AppErrorBoundaryState {
  error: Error | null;
}

export class AppErrorBoundary extends React.Component<
  AppErrorBoundaryProps,
  AppErrorBoundaryState
> {
  constructor(props: AppErrorBoundaryProps) {
    super(props);
    this.state = { error: null };
  }

  static getDerivedStateFromError(error: Error): AppErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error): void {
    reportClientError(error, { component: "AppErrorBoundary" });
  }

  render() {
    if (this.state.error) {
      const safeMessage = scrubSensitiveText(
        this.state.error.message || "An unexpected portal error occurred.",
      );
      return (
        <main
          role="alert"
          style={{
            minHeight: "100svh",
            background: "var(--bg-inset)",
            color: "var(--ink-primary)",
            display: "grid",
            placeItems: "center",
            padding: 24,
          }}
        >
          <section
            style={{
              maxWidth: 480,
              width: "100%",
              background: "var(--bg-surface)",
              border: "1px solid var(--border-hairline)",
              borderRadius: 14,
              padding: "24px 22px",
              display: "grid",
              gap: 14,
            }}
          >
            <div
              className="mono"
              style={{ fontSize: 11, letterSpacing: "0.12em", color: "var(--status-danger)" }}
            >
              PORTAL RECOVERY
            </div>
            <h1 style={{ margin: 0, fontSize: 20, fontWeight: 700, color: "var(--ink-primary)" }}>
              Something went wrong
            </h1>
            <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)" }}>{safeMessage}</p>
            <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
              <button
                type="button"
                className="acct-solid-btn"
                onClick={() => window.location.reload()}
              >
                Reload Page
              </button>
              <button
                type="button"
                className="acct-hairline-btn"
                onClick={() => {
                  this.setState({ error: null });
                  window.location.assign("/app/");
                }}
              >
                Cloud Home
              </button>
            </div>
          </section>
        </main>
      );
    }

    return this.props.children;
  }
}
