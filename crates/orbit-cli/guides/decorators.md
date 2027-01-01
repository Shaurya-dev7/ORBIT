# ORBIT Decorators & Zero-Rewrite Adapters

## Python (`orbit_sdk`)

```python
from orbit_sdk import OrbitApp

app = OrbitApp(base_url="http://127.0.0.1:8080")

@app.step("fetch_doc")
def fetch_doc(doc_id: str) -> dict:
    return {"id": doc_id, "text": "..."}

@app.agent(name="researcher", daily_budget_usd=1.0)
def researcher(doc_id: str) -> dict:
    return fetch_doc(doc_id)
```

- `OrbitLangGraphSaver`: 3-line durable checkpointer for LangGraph.
- `OrbitOpenAIAgentsRunner` / `wrap_openai_client`: drop-in gateway wrappers for OpenAI Agents SDK & `openai`.

## TypeScript (`@orbit/sdk`)

```ts
import { OrbitApp } from "@orbit/sdk";

const app = new OrbitApp({ baseUrl: "http://127.0.0.1:8080" });
const fetchDoc = app.step("fetch_doc", async (id: string) => ({ id }));
const researcher = app.agent({ name: "researcher" }, async (id: string) => fetchDoc(id));
```

Uses built-in `node:async_hooks` (`AsyncLocalStorage`) with zero runtime npm dependencies.
