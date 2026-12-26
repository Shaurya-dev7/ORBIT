#!/usr/bin/env node
/**
 * Zero-dependency HTTP load tester for ORBIT local endpoints.
 * Refuses non-loopback targets unless --allow-remote is explicitly passed.
 */

function parseArgs(argv) {
  const opts = {
    url: "http://127.0.0.1:8787/api/health/live",
    concurrency: 10,
    requests: 200,
    allowRemote: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--url" && argv[i + 1]) opts.url = argv[++i];
    else if (arg === "--concurrency" && argv[i + 1]) opts.concurrency = Math.max(1, Number(argv[++i]) || 10);
    else if (arg === "--requests" && argv[i + 1]) opts.requests = Math.max(1, Number(argv[++i]) || 200);
    else if (arg === "--allow-remote") opts.allowRemote = true;
  }
  return opts;
}

function isLoopbackHost(hostname) {
  return hostname === "127.0.0.1" || hostname === "localhost" || hostname === "::1" || hostname === "[::1]";
}

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return Number(sorted[idx].toFixed(2));
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const parsed = new URL(opts.url);
  if (!opts.allowRemote && !isLoopbackHost(parsed.hostname)) {
    console.error(
      `Refusing non-loopback target (${parsed.hostname}). Pass --allow-remote to load test remote hosts.`,
    );
    process.exit(2);
  }

  let nextIdx = 0;
  let errors = 0;
  const latencies = [];
  const startedAt = performance.now();

  async function worker() {
    while (true) {
      const idx = nextIdx++;
      if (idx >= opts.requests) return;
      const t0 = performance.now();
      try {
        const res = await fetch(opts.url, { signal: AbortSignal.timeout(5000) });
        await res.arrayBuffer();
        if (!res.ok) errors += 1;
      } catch {
        errors += 1;
      } finally {
        latencies.push(performance.now() - t0);
      }
    }
  }

  const workers = Array.from({ length: Math.min(opts.concurrency, opts.requests) }, () => worker());
  await Promise.all(workers);

  const totalMs = Math.max(1, performance.now() - startedAt);
  latencies.sort((a, b) => a - b);

  const summary = {
    url: opts.url,
    requests: opts.requests,
    concurrency: opts.concurrency,
    duration_ms: Number(totalMs.toFixed(2)),
    rps: Number(((opts.requests / totalMs) * 1000).toFixed(2)),
    p50_ms: percentile(latencies, 50),
    p95_ms: percentile(latencies, 95),
    p99_ms: percentile(latencies, 99),
    errors,
    error_rate_pct: Number(((errors / opts.requests) * 100).toFixed(2)),
  };

  console.log(JSON.stringify(summary, null, 2));
  if (errors > 0) process.exit(1);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
