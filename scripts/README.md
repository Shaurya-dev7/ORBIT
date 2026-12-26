# ORBIT Operational & Developer Scripts

| Script | Purpose | Usage |
| :--- | :--- | :--- |
| `dev-stack.ps1` / `dev-unified.mjs` | Local full-stack dev runner (`orbitd` + `cloud` BFF + unified `site`/`cloud` frontend) | `npm run dev` |
| `build-unified.mjs` | Builds unified `site/` + `cloud/` production bundle | `npm run build:web` |
| `check-migrations-safe.mjs` | Verifies SQLite & Postgres migrations are expand-safe | `node scripts/check-migrations-safe.mjs` |
| `scan-bundle-secrets.mjs` | Scans built `dist/` bundles for leaked API keys, tokens, or PII | `node scripts/scan-bundle-secrets.mjs` |
| `load-test.mjs` | Zero-dependency HTTP load tester (loopback-only unless `--allow-remote`) | `node scripts/load-test.mjs --url http://127.0.0.1:8787/api/health/live` |
| `purge-cdn-cache.mjs` | Purges Cloudflare/Vercel edge cache after deployment | `node scripts/purge-cdn-cache.mjs` |
| `backup-sqlite.sh` / `backup-sqlite.ps1` | WAL-safe SQLite `VACUUM INTO` + `PRAGMA integrity_check` backup | `.\scripts\backup-sqlite.ps1 -DbPath .\data\orbit.db` |
| `backup-postgres.sh` | Encrypted/verified Postgres `pg_dump` backup | `bash scripts/backup-postgres.sh` |
| `test_my_agent.py` | End-to-end local self-test against `orbitd` via `OrbitClient` | `uv run --directory sdk/python python ../../scripts/test_my_agent.py` |
