# ORBIT Zero-Downtime Migrations & Rollback Standard

## Expand -> Migrate -> Contract
1. **Expand:** Add new nullable columns, tables, or `IF NOT EXISTS` indexes in an additive migration (`0033_*`, `0024_*`) while existing code continues running safely.
2. **Migrate:** Deploy application code that reads/writes both old and new fields and backfills data asynchronously.
3. **Contract:** Only after previous application versions are fully drained, remove deprecated columns/tables in a dedicated migration annotated with `-- orbit:allow-contract-migration` after senior review.

## Automated CI Guard
- `node scripts/check-migrations-safe.mjs` scans `crates/orbit-state/migrations/` and `crates/orbit-state/migrations_pg/` and fails CI if unannotated destructive DDL (`DROP TABLE`, `DROP COLUMN`, `RENAME COLUMN`, `ALTER COLUMN ... TYPE`) is introduced.

## Automated Rollback
- `.github/workflows/deploy-staging.yml` verifies `/api/health/live` and `/api/health/ready` immediately after deploy and runs `wrangler rollback` if readiness checks fail.
