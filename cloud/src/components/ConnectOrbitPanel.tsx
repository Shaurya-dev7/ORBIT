import { useState } from "react";
import { Check, Copy, Eye, EyeOff, Sparkles, Terminal, X } from "lucide-react";

type ConnectTab = "prompt" | "claude" | "ide" | "sdk";

interface ConnectOrbitPanelProps {
  apiBaseUrl: string;
  portalOrigin: string;
  siteBaseUrl: string;
  freshApiKey: string | null;
  onDismissKey?: () => void;
  onClose?: () => void;
}

export function ConnectOrbitPanel({
  apiBaseUrl,
  portalOrigin,
  siteBaseUrl,
  freshApiKey,
  onDismissKey,
  onClose,
}: ConnectOrbitPanelProps) {
  const [activeTab, setActiveTab] = useState<ConnectTab>("prompt");
  const [includeRawKey, setIncludeRawKey] = useState<boolean>(Boolean(freshApiKey));
  const [copiedTab, setCopiedTab] = useState<ConnectTab | null>(null);

  const normalizedApi = (apiBaseUrl || "https://api.orbitkernel.dev").replace(/\/+$/, "");
  const mcpUrl = `${portalOrigin.replace(/\/+$/, "")}/api/mcp`;
  const docsUrl = `${siteBaseUrl.replace(/\/+$/, "")}/docs/`;
  const errorsJsonUrl = `${siteBaseUrl.replace(/\/+$/, "")}/docs/errors.json`;

  const effectiveKey =
    includeRawKey && freshApiKey ? freshApiKey : "$ORBIT_API_KEY";

  const snippets: Record<ConnectTab, string> = {
    prompt: `Integrate ORBIT as my deterministic AI execution & MCP governance layer:

1. Save credentials safely in .env (verify .env is in .gitignore; NEVER commit raw orb_... keys to Git):
   ORBIT_API_BASE_URL=${normalizedApi}
   ORBIT_MCP_URL=${mcpUrl}
   ORBIT_API_KEY=${effectiveKey}

2. Route LLM calls through ORBIT's OpenAI-compatible gateway by swapping base_url/baseURL to \${ORBIT_API_BASE_URL}/v1 and passing Authorization: Bearer \${ORBIT_API_KEY} (works with OpenAI, Anthropic, Vercel AI SDK, LangGraph, and CrewAI).

3. Connect ORBIT's Streamable HTTP MCP server so you can inspect workspace status, tasks, memory, and diagnose errors directly:
   claude mcp add --transport http orbit ${mcpUrl} --header "Authorization: Bearer ${effectiveKey}"

4. Whenever an ORBIT HTTP error (401/402/403/409/429) occurs, call the \`orbit_diagnose_error\` MCP tool or consult ${docsUrl} and ${errorsJsonUrl}.`,

    claude: `# 1. Register ORBIT as a Streamable HTTP MCP server in Claude Code
claude mcp add --transport http orbit ${mcpUrl} \\
  --header "Authorization: Bearer ${effectiveKey}"

# 2. Verify connection & inspect available tools
claude mcp list`,

    ide: `// Save to:
//   Cursor:   .cursor/mcp.json
//   Windsurf: ~/.codeium/windsurf/mcp_config.json
//   VS Code:  .vscode/mcp.json
{
  "mcpServers": {
    "orbit": {
      "url": "${mcpUrl}",
      "headers": {
        "Authorization": "Bearer ${effectiveKey}"
      }
    }
  }
}`,

    sdk: `# Python (2-line OpenAI SDK drop-in)
from openai import OpenAI
import os
client = OpenAI(base_url="${normalizedApi}/v1", api_key=os.environ.get("ORBIT_API_KEY", "${effectiveKey}"))

# TypeScript (OpenAI / Vercel AI SDK)
import OpenAI from "openai";
const orbit = new OpenAI({
  baseURL: "${normalizedApi}/v1",
  apiKey: process.env.ORBIT_API_KEY ?? "${effectiveKey}",
});`,
  };

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(snippets[activeTab]);
      setCopiedTab(activeTab);
      window.setTimeout(() => setCopiedTab(null), 1600);
    } catch {
      // ignore clipboard errors
    }
  };

  return (
    <section
      className="card"
      style={{
        border: "1px solid #334155",
        background: "var(--bg-code)",
        display: "grid",
        gap: 12,
      }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Sparkles size={16} color="var(--status-warn)" />
          <h2 style={{ margin: 0, fontSize: 15 }}>
            Connect Your AI &amp; IDE (Streamable HTTP MCP + SDK)
          </h2>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          {freshApiKey ? (
            <button
              type="button"
              className="btn"
              onClick={() => setIncludeRawKey((v) => !v)}
              title="Toggle between one-time memory-only key and safe $ORBIT_API_KEY placeholder"
            >
              {includeRawKey ? <EyeOff size={13} /> : <Eye size={13} />}
              {includeRawKey ? "Hide / Use $ORBIT_API_KEY" : "Include one-time key in copy"}
            </button>
          ) : null}
          {onClose ? (
            <button type="button" className="btn" onClick={onClose} aria-label="Close Connect Panel">
              <X size={14} />
            </button>
          ) : null}
        </div>
      </div>

      {freshApiKey ? (
        <div
          className="mono"
          style={{
            fontSize: 12,
            padding: "8px 10px",
            borderRadius: 6,
            border: "1px solid #b45309",
            background: "#451a03",
            color: "#fde68a",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            gap: 8,
            flexWrap: "wrap",
          }}
        >
          <span>
            One-time key held in memory only (clears on refresh). Never commit raw{" "}
            <code>orb_...</code> keys to Git.
          </span>
          {onDismissKey ? (
            <button type="button" className="btn" onClick={onDismissKey}>
              Clear Key From Memory
            </button>
          ) : null}
        </div>
      ) : (
        <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
          Using safe <code>$ORBIT_API_KEY</code> placeholder. Mint a new key to inject it once in memory.
        </div>
      )}

      <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center", justifyContent: "space-between" }}>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {(
            [
              ["prompt", "AI Setup Prompt"],
              ["claude", "Claude Code (MCP CLI)"],
              ["ide", "Cursor / Windsurf / VS Code"],
              ["sdk", "Python / TS SDK"],
            ] as [ConnectTab, string][]
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className={`btn ${activeTab === id ? "btn-primary" : ""}`}
              onClick={() => setActiveTab(id)}
            >
              <Terminal size={13} /> {label}
            </button>
          ))}
        </div>

        <button type="button" className="btn btn-primary" onClick={() => void handleCopy()}>
          {copiedTab === activeTab ? <Check size={13} /> : <Copy size={13} />}
          {copiedTab === activeTab ? "Copied!" : "Copy"}
        </button>
      </div>

      <pre
        className="mono"
        style={{
          margin: 0,
          padding: 14,
          borderRadius: 6,
          background: "var(--bg-alpine-night)",
          color: "var(--ink-ivory)",
          border: "1px solid var(--border-hairline)",
          fontSize: 12,
          overflowX: "auto",
          whiteSpace: "pre-wrap",
          wordBreak: "break-word",
        }}
      >
        {snippets[activeTab]}
      </pre>
    </section>
  );
}
