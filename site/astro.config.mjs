import { defineConfig } from "astro/config";
import sitemap from "@astrojs/sitemap";

export default defineConfig({
  site: process.env.PUBLIC_SITE_URL || "https://orbit-os.example.com",
  output: "static",
  trailingSlash: "always",
  compressHTML: true,
  prefetch: true,
  build: {
    format: "directory",
    inlineStylesheets: "always",
  },
  integrations: [
    sitemap({
      filter: (page) => !page.endsWith("/404/"),
    }),
  ],
});
