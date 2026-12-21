# ORBIT Deployment & Infrastructure

## Included Manifests

| File / Directory | Purpose |
| :--- | :--- |
| `deploy/docker-compose.yml` | Full local ORBIT stack (validated by `.github/workflows/ci.yml`). |
| `deploy/Dockerfile` | Multi-stage release container build for `orbitd` + `orbit`. |
| `deploy/helm/orbit/` | Production Kubernetes Helm chart for `orbitd` + PostgreSQL/S3 backends. |
| `docker-compose.postgres.yml` (repo root) | Standalone PostgreSQL 16 local dev/CI service for `PostgresStore` conformance testing. |
| `docker-compose.s3.yml` (repo root) | Standalone MinIO S3-compatible object store for `ObjectArtifactStore` testing. |
