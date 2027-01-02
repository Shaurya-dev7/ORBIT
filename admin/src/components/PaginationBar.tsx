import React from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";

interface Props {
  offset: number;
  limit: number;
  count: number;
  total: number;
  hasMore: boolean;
  loading?: boolean;
  onChangeOffset: (nextOffset: number) => void;
}

export const PaginationBar: React.FC<Props> = ({
  offset,
  limit,
  count,
  total,
  hasMore,
  loading,
  onChangeOffset,
}) => {
  const start = total === 0 ? 0 : offset + 1;
  const end = total === 0 ? 0 : offset + count;
  return (
    <div className="crg-pagination">
      <span className="mono">
        {start}–{end} of {total}
      </span>
      <div style={{ display: "flex", gap: 6 }}>
        <button
          type="button"
          className="btn"
          style={{ padding: "4px 10px", fontSize: 11 }}
          disabled={loading || offset === 0}
          onClick={() => onChangeOffset(Math.max(0, offset - limit))}
        >
          <ChevronLeft size={13} /> Previous
        </button>
        <button
          type="button"
          className="btn"
          style={{ padding: "4px 10px", fontSize: 11 }}
          disabled={loading || !hasMore}
          onClick={() => onChangeOffset(offset + limit)}
        >
          Next <ChevronRight size={13} />
        </button>
      </div>
    </div>
  );
};
