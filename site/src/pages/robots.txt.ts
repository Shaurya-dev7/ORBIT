import type { APIRoute } from "astro";
import { SITE_URL } from "../config/site";

export const prerender = true;

const SHARED_RULES = `Allow: /
Disallow: /app/
Disallow: /api/
Disallow: /404/`;

// Per RFC 9309, named User-agent groups override User-agent: *,
// so Disallow rules MUST be repeated inside every named group.
const AI_AND_SEARCH_BOTS = [
  "Googlebot",
  "Bingbot",
  "Applebot",
  "OAI-SearchBot",
  "ChatGPT-User",
  "GPTBot",
  "Claude-SearchBot",
  "Claude-User",
  "ClaudeBot",
  "Claude-Web",
  "PerplexityBot",
  "Perplexity-User",
  "Google-Extended",
  "Applebot-Extended",
];

export const GET: APIRoute = () => {
  const origin = SITE_URL.replace(/\/+$/, "");
  const namedBlocks = AI_AND_SEARCH_BOTS.map(
    (bot) => `User-agent: ${bot}\n${SHARED_RULES}`,
  ).join("\n\n");

  const body = `User-agent: *
${SHARED_RULES}

# Explicit Search, Answer Engine & AI Retrieval Crawler Policy (RFC 9309)
${namedBlocks}

Sitemap: ${origin}/sitemap-index.xml
# LLMs-Txt: ${origin}/llms.txt
# LLMs-Full-Txt: ${origin}/llms-full.txt
`;

  return new Response(body, {
    headers: {
      "content-type": "text/plain; charset=utf-8",
    },
  });
};
