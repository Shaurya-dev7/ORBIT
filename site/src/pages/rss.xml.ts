import type { APIRoute } from "astro";
import { BLOG_POSTS } from "../data/blogs";
import { SITE_URL } from "../config/site";

export const prerender = true;

function escXml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}

export const GET: APIRoute = async () => {
  const origin = SITE_URL.replace(/\/+$/, "");
  const posts = [...BLOG_POSTS].sort((a, b) =>
    b.pubDate.localeCompare(a.pubDate),
  );

  const items = posts
    .map((p) => {
      const link = `${origin}/blogs/${p.slug}/`;
      const pub = new Date(`${p.pubDate}T00:00:00Z`).toUTCString();
      return `    <item>
      <title>${escXml(p.title)}</title>
      <link>${escXml(link)}</link>
      <guid isPermaLink="true">${escXml(link)}</guid>
      <pubDate>${escXml(pub)}</pubDate>
      <description>${escXml(p.description)}</description>
    </item>`;
    })
    .join("\n");

  const xml = `<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom">
  <channel>
    <title>ORBIT Engineering Blog</title>
    <link>${escXml(origin)}/blogs/</link>
    <atom:link href="${escXml(origin)}/rss.xml" rel="self" type="application/rss+xml" />
    <description>Deterministic Rust execution kernel, crash recovery, and zero-trust AI infrastructure notes.</description>
    <language>en-us</language>
${items}
  </channel>
</rss>
`;

  return new Response(xml, {
    headers: {
      "content-type": "application/rss+xml; charset=utf-8",
    },
  });
};
