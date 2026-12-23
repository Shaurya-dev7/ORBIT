import type { APIRoute } from "astro";
import { SITE_URL } from "../../config/site";
import { ERROR_CATEGORIES, ORBIT_ERRORS } from "../../data/errors";

export const prerender = true;

export const GET: APIRoute = () => {
  const origin = SITE_URL.replace(/\/+$/, "");
  const payload = {
    schema_version: "2026-12-v1",
    docs_url: `${origin}/docs/errors/`,
    llms_full_url: `${origin}/llms-full.txt`,
    error_count: ORBIT_ERRORS.length,
    categories: ERROR_CATEGORIES,
    errors: ORBIT_ERRORS,
  };
  return new Response(JSON.stringify(payload, null, 2), {
    headers: {
      "content-type": "application/json; charset=utf-8",
    },
  });
};
