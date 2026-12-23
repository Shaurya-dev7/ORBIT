# ORBIT SDK Release & Publish Checklist

Release steps for **`orbit-sdk`** (`sdk/python/`) on PyPI and **`@orbit/sdk`** (`sdk/typescript/`) on npm.

---

## 1. Pre-Publish Parity & Version Hygiene
1. Confirm `protocol/openapi/v1/openapi.json` passes `cargo test -p orbit-api --test openapi_parity`.
2. When bumping release versions, keep all packages aligned intentionally:
   - `sdk/python/pyproject.toml` (`version = "1.0.0"`)
   - `sdk/typescript/package.json` (`"version": "1.0.0"`)
3. Never include `.env`, `.dev.vars`, `*.db`, or test artifacts in built tarballs/wheels.

---

## 2. Python SDK (`orbit-sdk` -> PyPI)
Run from repository root:
```bash
# 1. Lint & test
uv run --directory sdk/python ruff check .
uv run --directory sdk/python pytest -v

# 2. Build wheel + source distribution
uv build --directory sdk/python --out-dir ../../target/dist_python

# 3. Inspect contents before publishing
ls -lh target/dist_python/

# 4. Publish (requires UV_PUBLISH_TOKEN or PyPI Trusted Publishing)
uv publish target/dist_python/*
```

---

## 3. TypeScript SDK (`@orbit/sdk` -> npm)
Run from repository root:
```bash
# 1. Typecheck, build, and run tests
npm --prefix sdk/typescript run typecheck
npm --prefix sdk/typescript run build
npm --prefix sdk/typescript test

# 2. Dry-run tarball inspection (verify dist/ and zero extra files)
npm --prefix sdk/typescript pack --dry-run

# 3. Publish (scoped package; requires npm login / NPM_TOKEN)
npm --prefix sdk/typescript publish --access public
```
