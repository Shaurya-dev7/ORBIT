# ORBIT SDK & MCP Registry Publish Checklist

Release steps for **`orbit-sdk`** (`sdk/python/` on PyPI), **`@orbit/sdk`** (`sdk/typescript/` on npm), and listing ORBIT's Streamable HTTP MCP server (`POST /api/mcp`) in the **Official MCP Registry**, **Claude Connectors Directory**, and **ChatGPT Plugin / Actions Directory**.

---

## 1. Pre-Publish Parity & Version Hygiene
1. Confirm `protocol/openapi/v1/openapi.json` passes `cargo test -p orbit-api --test openapi_parity`.
2. Keep `sdk/python/pyproject.toml` (`1.0.0`) and `sdk/typescript/package.json` (`1.0.0`) aligned intentionally on release bumps.
3. Never include `.env`, `.dev.vars`, `*.db`, or scratch artifacts in built packages.

---

## 2. Python SDK (`orbit-sdk` -> PyPI)
```bash
uv run --directory sdk/python ruff check .
uv run --directory sdk/python pytest -v
uv build --directory sdk/python --out-dir ../../target/dist_python
ls -lh target/dist_python/
uv publish target/dist_python/*
```

---

## 3. TypeScript SDK (`@orbit/sdk` -> npm)
```bash
npm --prefix sdk/typescript run typecheck
npm --prefix sdk/typescript run build
npm --prefix sdk/typescript test
npm pack ./sdk/typescript --dry-run
npm --prefix sdk/typescript publish --access public
```

---

## 4. Official MCP Registry (`server.json` via `mcp-publisher`)
List ORBIT's live Streamable HTTP MCP endpoint (`https://app.<yourdomain>/api/mcp`) so Claude Code, Cursor, Windsurf, and VS Code users can discover it cleanly:
1. Create a minimal `server.json` pointing to:
   - `transport.type`: `"streamable-http"`
   - `transport.url`: `"https://app.<yourdomain>/api/mcp"`
   - `authentication`: Bearer token (`Authorization: Bearer orb_...`)
2. Authenticate and publish using `mcp-publisher`:
   ```bash
   mcp-publisher login dns --domain <yourdomain>
   mcp-publisher validate server.json
   mcp-publisher publish
   ```

---

## 5. Claude Connectors & ChatGPT Directories
1. **Claude Connectors Directory:** Submit `https://app.<yourdomain>/api/mcp` with documentation (`https://<yourdomain>/docs/quickstart/`), privacy policy (`https://<yourdomain>/privacy/`), and support email.
2. **ChatGPT Actions / Directory:** Submit `protocol/openapi/v1/openapi.json` with Bearer `orb_...` auth.
3. **Reviewer Test Account:** Keep a dedicated non-expired reviewer account (with pre-funded starter NanoUsd credits and a scoped `orb_...` test key) active during directory review, and revoke/rotate after approval.
