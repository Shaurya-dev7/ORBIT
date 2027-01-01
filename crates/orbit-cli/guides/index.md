# ORBIT Offline Guide (`orbit guide`)

ORBIT (`orbitd`) is a zero-trust Rust execution kernel for production AI agents.

## Available Topics

- `orbit guide quickstart` — 60-second local launch & OpenAI drop-in setup
- `orbit guide decorators` — Python & TypeScript `OrbitApp`, LangGraph & OpenAI Agents adapters
- `orbit guide gateway` — 3-tier verification, breakpoint compaction, AIMD, soft budgets & `SingleFlight`
- `orbit guide security` — 6 kernel invariants, CaMeL provenance, MCP quarantine & Firecracker/gVisor
- `orbit guide traps` — Common footguns and how ORBIT prevents silent failures

## 60-Second Quickstart

```bash
orbit up --ui-dir web/dist
# Point any OpenAI-compatible client at http://127.0.0.1:8080/v1
orbit status
```
