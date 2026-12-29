import React from "react";
import { reportClientError } from "../lib/errorTracking";

interface SectionErrorBoundaryProps {
  resetKey: string;
  children: React.ReactNode;
}

interface SectionErrorBoundaryState {
  error: Error | null;
}

export class SectionErrorBoundary extends React.Component<
  SectionErrorBoundaryProps,
  SectionErrorBoundaryState
> {
  constructor(props: SectionErrorBoundaryProps) {
    super(props);
    this.state = { error: null };
  }

  static getDerivedStateFromError(error: Error): SectionErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error): void {
    reportClientError(error, { component: `SectionErrorBoundary:${this.props.resetKey}` });
  }

  componentDidUpdate(prevProps: SectionErrorBoundaryProps): void {
    if (prevProps.resetKey !== this.props.resetKey && this.state.error !== null) {
      this.setState({ error: null });
    }
  }

  render() {
    if (this.state.error) {
      return (
        <section
          role="alert"
          className="acct-card"
          style={{ padding: "24px 22px", display: "grid", gap: 12 }}
        >
          <div className="acct-eyebrow" style={{ color: "var(--status-danger)" }}>
            SECTION RECOVERY
          </div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 700, color: "var(--ink-primary)" }}>
            Something went wrong in this section
          </h2>
          <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-muted)" }}>
            {this.state.error.message || "An unexpected rendering error occurred."}
          </p>
          <div>
            <button
              type="button"
              className="acct-solid-btn"
              onClick={() => this.setState({ error: null })}
            >
              Reload Section
            </button>
          </div>
        </section>
      );
    }
    return this.props.children;
  }
}
