import { ORBIT_ERRORS } from "./errors";

export interface DocsTreeLink {
  label: string;
  href: string;
  badge?: string;
}

export interface DocsTreeGroup {
  id: string;
  label: string;
  defaultOpen?: boolean;
  items: DocsTreeLink[];
}

export interface DocsSdkTile {
  id: string;
  label: string;
  href: string;
  short: string;
  desc: string;
}

export const DOCS_TOP_LINKS: DocsTreeLink[] = [
  { label: "Home", href: "/docs/" },
  { label: "Quickstart", href: "/docs/quickstart/" },
  { label: "SDKs & MCP", href: "/docs/quickstart/#sdk-tabs" },
  { label: "Capabilities", href: "/docs/capabilities/" },
  { label: "Errors", href: "/docs/errors/" },
];

export const DOCS_PRIMARY_LINKS: DocsTreeLink[] = [
  { label: "Home", href: "/docs/" },
  { label: "Quickstart (5-Min Setup)", href: "/docs/quickstart/" },
];

export const DOCS_TREE_GROUPS: DocsTreeGroup[] = [
  {
    id: "get-started",
    label: "Get Started",
    defaultOpen: true,
    items: [
      { label: "2-Line Gateway Swap", href: "/docs/quickstart/#gateway-swap" },
      { label: "ORBIT Cloud (BYOK)", href: "/docs/quickstart/#cloud-setup" },
      { label: "Local Rust Daemon (orbitd)", href: "/docs/quickstart/#local-setup" },
      { label: "Verify First Run", href: "/docs/quickstart/#verify-run" },
    ],
  },
  {
    id: "sdks",
    label: "SDKs & Integrations",
    defaultOpen: true,
    items: [
      { label: "Python SDK (orbit-sdk)", href: "/docs/quickstart/?sdk=python#sdk-tabs" },
      { label: "TypeScript SDK (@orbit-ai/sdk)", href: "/docs/quickstart/?sdk=typescript#sdk-tabs" },
      { label: "Rust Core & Protocol", href: "/docs/quickstart/?sdk=rust#sdk-tabs" },
      { label: "OpenAI / Anthropic Drop-In", href: "/docs/quickstart/?sdk=openai#sdk-tabs" },
      { label: "LangGraph & Agent Loops", href: "/docs/quickstart/?sdk=langgraph#sdk-tabs" },
      { label: "HTTP / cURL API", href: "/docs/quickstart/?sdk=curl#sdk-tabs" },
    ],
  },
  {
    id: "mcp-ai",
    label: "Develop with AI (MCP)",
    defaultOpen: false,
    items: [
      { label: "Streamable HTTP MCP Server", href: "/docs/quickstart/#mcp-setup" },
      { label: "Claude Code / Cursor / Windsurf", href: "/docs/quickstart/?sdk=mcp#sdk-tabs" },
      { label: "6 Live MCP Tools Reference", href: "/docs/quickstart/#mcp-tools" },
      { label: "AI Context Files (llms.txt)", href: "/llms-full.txt" },
    ],
  },
  {
    id: "capabilities",
    label: "Core Capabilities",
    defaultOpen: false,
    items: [
      { label: "24-Provider Adaptive Gateway", href: "/docs/capabilities/#gateway" },
      { label: "Crash Recovery & $0 Replay", href: "/docs/capabilities/#recovery" },
      { label: "OUTCOME_UNKNOWN Side Effects", href: "/docs/capabilities/#effects" },
      { label: "Atomic NanoUsd Budgets", href: "/docs/capabilities/#budgets" },
      { label: "1-RTT Hybrid Memory & Swarms", href: "/docs/capabilities/#memory" },
      { label: "Zero-Trust Security & PII Shield", href: "/docs/capabilities/#security" },
      { label: "Honest Reliability Boundaries", href: "/docs/capabilities/#boundaries" },
    ],
  },
  {
    id: "cli-ops",
    label: "CLI (orbit) & Ops",
    defaultOpen: false,
    items: [
      { label: "CLI Commands (orbit up / trace / top / steer)", href: "/docs/capabilities/#cli" },
      { label: "Self-Hosted Enterprise VPC", href: "/docs/capabilities/#enterprise" },
      { label: "Benchmarks & Gauntlet (6/6)", href: "/benchmarks/" },
    ],
  },
  {
    id: "errors",
    label: "Troubleshooting & Errors",
    defaultOpen: false,
    items: [
      { label: `Error Encyclopedia (${ORBIT_ERRORS.length} Codes)`, href: "/docs/errors/" },
      { label: "Auth & Onboarding Errors", href: "/docs/errors/?cat=auth" },
      { label: "BYOK & Provider Errors", href: "/docs/errors/?cat=byok" },
      { label: "Credits & Budget Errors", href: "/docs/errors/?cat=billing" },
      { label: "Crash & Side-Effect Errors", href: "/docs/errors/?cat=recovery" },
      { label: "MCP & IDE Setup Errors", href: "/docs/errors/?cat=mcp" },
    ],
  },
];

export const DOCS_FOOTER_LINKS: DocsTreeLink[] = [
  { label: "Compliance & Security", href: "/compliance/" },
  { label: "System Status", href: "/status/" },
  { label: "Changelog", href: "/changelog/" },
];

export const DOCS_SDK_TILES: DocsSdkTile[] = [
  { id: "python", label: "Python", href: "/docs/quickstart/?sdk=python#sdk-tabs", short: "PY", desc: "orbit-sdk + OpenAI drop-in" },
  { id: "typescript", label: "TypeScript", href: "/docs/quickstart/?sdk=typescript#sdk-tabs", short: "TS", desc: "@orbit-ai/sdk & fetch client" },
  { id: "rust", label: "Rust", href: "/docs/quickstart/?sdk=rust#sdk-tabs", short: "RS", desc: "orbit-core & orbitd kernel" },
  { id: "mcp", label: "MCP", href: "/docs/quickstart/?sdk=mcp#sdk-tabs", short: "MCP", desc: "Streamable HTTP MCP tools" },
  { id: "openai", label: "OpenAI", href: "/docs/quickstart/?sdk=openai#sdk-tabs", short: "OAI", desc: "/v1/responses & chat swap" },
  { id: "anthropic", label: "Anthropic", href: "/docs/quickstart/?sdk=anthropic#sdk-tabs", short: "ANT", desc: "Native Claude messages proxy" },
  { id: "langgraph", label: "LangGraph", href: "/docs/quickstart/?sdk=langgraph#sdk-tabs", short: "LG", desc: "Deterministic agent loops" },
  { id: "curl", label: "cURL", href: "/docs/quickstart/?sdk=curl#sdk-tabs", short: "SH", desc: "Direct HTTP/JSON syscalls" },
];
