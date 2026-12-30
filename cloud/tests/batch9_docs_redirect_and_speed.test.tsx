import { describe, expect, it } from "vitest";
import appSource from "../src/App.tsx?raw";
import docsSource from "../src/components/OrbitCloudDocs.tsx?raw";
import indexHtml from "../index.html?raw";
import viteConfigSource from "../vite.config.ts?raw";
import worker from "../worker/index";

describe("Batch 9: Public /docs routing & instant B2B -> Cloud transitions", () => {
  it("Worker BFF serves public /docs routes directly (200) without redirecting to /app/docs while preserving /docs/*.json", async () => {
    const cases: string[] = [
      "/docs",
      "/docs/",
      "/docs/quickstart",
      "/docs/capabilities",
      "/docs/errors",
    ];

    for (const reqPath of cases) {
      const res = await worker.fetch(
        new Request(`https://orbitkernel.dev${reqPath}`),
        {
          ORBIT_API_BASE_URL: "https://api.orbitkernel.dev",
          ASSETS: {
            fetch: async () => new Response("<html>docs</html>", { status: 200, headers: { "content-type": "text/html" } }),
          },
        },
      );
      expect(res.status, `status for ${reqPath}`).toBe(200);
      expect(res.headers.get("location"), `location for ${reqPath}`).toBeNull();
    }

    // Machine JSON endpoints must NOT redirect
    const jsonRes = await worker.fetch(
      new Request("https://orbitkernel.dev/docs/errors.json"),
      {
        ORBIT_API_BASE_URL: "https://api.orbitkernel.dev",
        ASSETS: {
          fetch: async () => new Response('{"error_count":80}', { status: 200, headers: { "content-type": "application/json" } }),
        },
      },
    );
    expect(jsonRes.status).toBe(200);

    const searchJsonRes = await worker.fetch(
      new Request("https://orbitkernel.dev/docs/search-index.json"),
      {
        ORBIT_API_BASE_URL: "https://api.orbitkernel.dev",
        ASSETS: {
          fetch: async () => new Response('{"items":[]}', { status: 200, headers: { "content-type": "application/json" } }),
        },
      },
    );
    expect(searchJsonRes.status).toBe(200);
  });

  it("App.tsx never blocks public routes behind OrbitSolarPreloader and lazy-loads heavy views", () => {
    expect(appSource).toContain("isPublicInstantRoute");
    expect(appSource).toContain('currentSubPath.startsWith("/docs")');
    expect(appSource).toContain('currentSubPath.startsWith("/use-cases")');
    expect(appSource).toContain("if (authState === \"checking\" && !bootstrap && !isPublicInstantRoute)");
    expect(appSource).toContain("const OrbitCloudLanding = React.lazy(");
    expect(appSource).toContain("const OrbitAuthPage = React.lazy(");
    expect(appSource).toContain("const ApiKeysView = React.lazy(");
    expect(appSource).toContain("orbit_cloud_shell_meta");
  });

  it("OrbitCloudDocs supports #quickstart, #capabilities, and #errors hash deep-linking", () => {
    expect(docsSource).toContain("HASH_SECTION_MAP");
    expect(docsSource).toContain('capabilities: "gateway"');
    expect(docsSource).toContain('errors: "errors"');
    expect(docsSource).toContain('quickstart: "quickstart"');
    expect(docsSource).toContain("hashchange");
  });

  it("vite.config.ts splits route chunks cleanly and warms up key client files in dev", () => {
    expect(viteConfigSource).toContain('return "chunk-docs"');
    expect(viteConfigSource).toContain('return "chunk-auth"');
    expect(viteConfigSource).toContain('return "chunk-landing"');
    expect(viteConfigSource).toContain("optimizeDeps");
    expect(viteConfigSource).toContain("clientFiles");
    expect(indexHtml).toContain("dns-prefetch");
  });
});
