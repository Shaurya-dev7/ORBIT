import type { APIRoute } from "astro";
import { SITE_URL } from "../config/site";

export const prerender = true;

export const GET: APIRoute = () => {
  const origin = SITE_URL.replace(/\/+$/, "");
  const body = `User-agent: *
Allow: /
Disallow: /app/
Disallow: /api/
Disallow: /404/

# AI Search & Answer Engine Crawlers (explicitly permitted)
User-agent: OAI-SearchBot
Allow: /

User-agent: ChatGPT-User
Allow: /

User-agent: ClaudeBot
Allow: /

User-agent: Claude-SearchBot
Allow: /

User-agent: Claude-User
Allow: /

User-agent: Claude-Web
Allow: /

User-agent: PerplexityBot
Allow: /

User-agent: Google-Extended
Allow: /

Sitemap: ${origin}/sitemap-index.xml
# LLMs-Txt: ${origin}/llms.txt
`;

  return new Response(body, {
    headers: {
      "content-type": "text/plain; charset=utf-8",
    },
  });
};
