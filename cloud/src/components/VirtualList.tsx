import React, { useState } from "react";

export interface VirtualListProps<T> {
  items: readonly T[];
  rowHeight: number;
  height?: number;
  overscan?: number;
  getKey?: (item: T, index: number) => string | number;
  renderRow: (item: T, index: number) => React.ReactNode;
  className?: string;
}

/**
 * Zero-dependency virtualized list for large datasets (> 60 rows).
 * Falls back to normal flow rendering when items.length <= 60.
 */
export function VirtualList<T>({
  items,
  rowHeight,
  height = 420,
  overscan = 6,
  getKey,
  renderRow,
  className,
}: VirtualListProps<T>) {
  const [scrollTop, setScrollTop] = useState(0);

  if (items.length <= 60) {
    return (
      <div className={className}>
        {items.map((item, idx) => (
          <React.Fragment key={getKey ? getKey(item, idx) : idx}>
            {renderRow(item, idx)}
          </React.Fragment>
        ))}
      </div>
    );
  }

  const totalHeight = items.length * rowHeight;
  const startIndex = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const visibleCount = Math.ceil(height / rowHeight) + overscan * 2;
  const endIndex = Math.min(items.length, startIndex + visibleCount);
  const offsetY = startIndex * rowHeight;

  return (
    <div
      className={className}
      onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
      style={{
        height,
        overflowY: "auto",
        position: "relative",
      }}
    >
      <div style={{ height: totalHeight, position: "relative" }}>
        <div style={{ transform: `translateY(${offsetY}px)` }}>
          {items.slice(startIndex, endIndex).map((item, relIdx) => {
            const absIdx = startIndex + relIdx;
            return (
              <div
                key={getKey ? getKey(item, absIdx) : absIdx}
                style={{ minHeight: rowHeight }}
              >
                {renderRow(item, absIdx)}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
