import type { APIRoute } from "astro";
import { getCollection } from "astro:content";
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
  const posts = (await getCollection("blog")).sort((a, b) =>
    b.data.pubDate.localeCompare(a.data.pubDate),
  );

  const items = posts
    .map((p) => {
      const link = `${origin}/blog/${p.id}/`;
      const pub = new Date(`${p.data.pubDate}T00:00:00Z`).toUTCString();
      return `    <item>
      <title>${escXml(p.data.title)}</title>
      <link>${escXml(link)}</link>
      <guid isPermaLink="true">${escXml(link)}</guid>
      <pubDate>${escXml(pub)}</pubDate>
      <description>${escXml(p.data.description)}</description>
    </item>`;
    })
    .join("\n");

  const xml = `<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom">
  <channel>
    <title>ORBIT Engineering Blog</title>
    <link>${escXml(origin)}/blog/</link>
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
