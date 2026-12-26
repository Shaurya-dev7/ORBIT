export function SectionSkeleton() {
  return (
    <div style={{ display: "grid", gap: 16 }} aria-busy="true" aria-label="Loading section">
      <div className="orbit-skeleton-line" style={{ width: 180, height: 22 }} />
      <div className="acct-card" style={{ padding: 20, display: "grid", gap: 12 }}>
        <div className="orbit-skeleton-line" style={{ width: "42%", height: 14 }} />
        <div className="orbit-skeleton-line" style={{ width: "88%", height: 12 }} />
        <div className="orbit-skeleton-line" style={{ width: "72%", height: 12 }} />
      </div>
      <div className="acct-card" style={{ padding: 20, display: "grid", gap: 12 }}>
        <div className="orbit-skeleton-line" style={{ width: "35%", height: 14 }} />
        <div className="orbit-skeleton-line" style={{ width: "92%", height: 42 }} />
        <div className="orbit-skeleton-line" style={{ width: "64%", height: 12 }} />
      </div>
    </div>
  );
}
