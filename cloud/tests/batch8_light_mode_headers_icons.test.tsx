import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import indexHtml from "../index.html?raw";
import { OrbitCloudDocs } from "../src/components/OrbitCloudDocs";
import { TechIcon, type TechIconName } from "../src/components/TechIcons";
import { applyOrbitTheme, readStoredTheme, THEME_CHANGE_EVENT } from "../src/lib/useTheme";

describe("Batch 8: Light mode theme engine, B2B fonts, centered Docs header & crisp TechIcons", () => {
  it("applyOrbitTheme updates dataset, persists localStorage, and broadcasts custom sync event", () => {
    const prevDoc = globalThis.document;
    const prevWin = globalThis.window;
    const store = new Map<string, string>();
    const dispatched: Array<{ type: string; detail?: unknown }> = [];
    const docStub = {
      documentElement: { dataset: {} as Record<string, string> },
    };
    const winStub = {
      localStorage: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => {
          store.set(k, v);
        },
      },
      dispatchEvent: (evt: Event & { detail?: unknown }) => {
        dispatched.push({ type: evt.type, detail: evt.detail });
        return true;
      },
    };
    // @ts-expect-error minimal DOM stub for node vitest env
    globalThis.document = docStub;
    // @ts-expect-error minimal window stub for node vitest env
    globalThis.window = winStub;
    try {
      applyOrbitTheme("light");
      expect(docStub.documentElement.dataset.theme).toBe("light");
      expect(store.get("orbit-theme")).toBe("light");
      expect(readStoredTheme()).toBe("light");
      expect(dispatched).toEqual([{ type: THEME_CHANGE_EVENT, detail: "light" }]);

      applyOrbitTheme("dark");
      expect(docStub.documentElement.dataset.theme).toBe("dark");
      expect(store.get("orbit-theme")).toBe("dark");
      expect(dispatched[1]).toEqual({ type: THEME_CHANGE_EVENT, detail: "dark" });
    } finally {
      globalThis.document = prevDoc;
      globalThis.window = prevWin;
    }
  });

  it("renders OrbitCloudDocs with unified CloudTopHeader, no redundant sub-bar, semantic status pills, and all 8 upgraded TechIcons", () => {
    const html = renderToStaticMarkup(
      <OrbitCloudDocs
        siteBaseUrl="https://orbitkernel.dev"
        onBackHome={vi.fn()}
        onOpenAuth={vi.fn()}
      />,
    );
    expect(html).toContain("cloud-top-header");
    expect(html).toContain("cloud-top-left");
    expect(html).toContain("cloud-top-center");
    expect(html).toContain("cloud-top-right");
    expect(html).not.toContain("ocd-subbar");
    expect(html).toContain("ocd-status-tag is-danger");
    expect(html).toContain("ocd-status-tag is-warn");
    expect(html).toContain("Platform");
    expect(html).toContain("Docs");
    expect(html).toContain("Pricing");
    expect(html).toContain("Use Cases");
    expect(html).toContain("Resources");

    const icons: TechIconName[] = [
      "python",
      "typescript",
      "rust",
      "mcp",
      "openai",
      "anthropic",
      "langgraph",
      "terminal",
    ];
    for (const name of icons) {
      const svg = renderToStaticMarkup(<TechIcon name={name} size={20} />);
      expect(svg).toContain("<svg");
      expect(svg).toContain('viewBox="0 0 24 24"');
    }
  });

  it("cloud/index.html loads all 4 B2B Google Fonts and external theme-init.js", () => {
    expect(indexHtml).toContain("Plus+Jakarta+Sans");
    expect(indexHtml).toContain("JetBrains+Mono");
    expect(indexHtml).toContain("Playfair+Display");
    expect(indexHtml).toContain("Anton");
    expect(indexHtml).toContain('<script src="/app/theme-init.js"></script>');
  });
});
