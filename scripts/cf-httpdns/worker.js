const UPSTREAM = "https://cloudflare-dns.com/dns-query";
const ALLOWED_TYPES = new Set(["A", "AAAA", "1", "28"]);

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (url.pathname !== "/dns-query") {
      return new Response("Not Found", { status: 404 });
    }
    if (request.method !== "GET") {
      return new Response("Method Not Allowed", { status: 405 });
    }

    if (env.DRJ_HTTPDNS_TOKEN) {
      const auth = request.headers.get("Authorization") || "";
      if (auth !== `Bearer ${env.DRJ_HTTPDNS_TOKEN}`) {
        return new Response("Unauthorized", { status: 401 });
      }
    }

    const name = (url.searchParams.get("name") || "").trim().toLowerCase();
    const type = (url.searchParams.get("type") || "A").trim().toUpperCase();
    if (!name || name.length > 253 || !ALLOWED_TYPES.has(type)) {
      return new Response(JSON.stringify({ error: "invalid_dns_query" }), {
        status: 400,
        headers: { "content-type": "application/json; charset=utf-8" },
      });
    }

    const cacheKey = new Request(`${url.origin}/dns-query?name=${encodeURIComponent(name)}&type=${type}`);
    const cache = caches.default;
    const cached = await cache.match(cacheKey);
    if (cached) {
      return cached;
    }

    const upstreamUrl = `${UPSTREAM}?name=${encodeURIComponent(name)}&type=${encodeURIComponent(type)}`;
    const upstreamResp = await fetch(upstreamUrl, {
      headers: { Accept: "application/dns-json" },
    });
    if (!upstreamResp.ok) {
      return new Response(JSON.stringify({ error: "upstream_error", status: upstreamResp.status }), {
        status: 502,
        headers: { "content-type": "application/json; charset=utf-8" },
      });
    }

    const body = await upstreamResp.text();
    const response = new Response(body, {
      status: 200,
      headers: {
        "content-type": "application/dns-json; charset=utf-8",
        "cache-control": "public, max-age=60",
      },
    });
    ctx.waitUntil(cache.put(cacheKey, response.clone()));
    return response;
  },
};
