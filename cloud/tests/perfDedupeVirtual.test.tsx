import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { createCloudApi } from "../src/lib/cloudApi";
import { VirtualList } from "../src/components/VirtualList";

describe("Ticket 2: In-Flight GET Deduplication & VirtualList", () => {
  it("deduplicates simultaneous identical GET requests into 1 underlying fetch", async () => {
    let fetchCount = 0;
    let release!: () => void;
    const gate = new Promise<void>((r) => {
      release = r;
    });

    const api = createCloudApi({
      getJwt: () => "eyJ.eyJ.sig",
      setJwt: () => undefined,
      getWorkspaceTenant: () => "t_1",
      fetchImpl: async () => {
        fetchCount += 1;
        await gate;
        return new Response(JSON.stringify({ ok: true, count: fetchCount }), { status: 200 });
      },
    });

    const p1 = api.getProfile();
    const p2 = api.getProfile();
    const p3 = api.getProfile();

    expect(fetchCount).toBe(1);
    release();

    const [r1, r2, r3] = await Promise.all([p1, p2, p3]);
    expect(r1).toEqual({ ok: true, count: 1 });
    expect(r2).toEqual({ ok: true, count: 1 });
    expect(r3).toEqual({ ok: true, count: 1 });

    // Next sequential GET after completion fires a fresh fetch
    const r4 = await api.getProfile();
    expect(fetchCount).toBe(2);
    expect(r4).toEqual({ ok: true, count: 2 });
  });

  it("renders only visible rows + overscan in VirtualList for 2,000 items", () => {
    const items = Array.from({ length: 2000 }, (_, i) => ({ id: i, label: `Event #${i}` }));
    const html = renderToStaticMarkup(
      <VirtualList
        items={items}
        rowHeight={50}
        height={300}
        overscan={4}
        renderRow={(item) => <div data-row={item.id}>{item.label}</div>}
      />,
    );
    const matches = html.match(/data-row="/g) ?? [];
    expect(matches.length).toBeLessThan(30);
    expect(html).toContain("Event #0");
    expect(html).not.toContain("Event #1999");
  });
});
