import { copyText } from "./ui-utils";

interface SearchEntry {
  title: string;
  section: string;
  category: "Guide" | "SDK" | "MCP" | "CLI" | "Error";
  url: string;
  summary: string;
  keywords: string;
}

const THEME_STORAGE_KEY = "orbit-docs-theme";
const TREE_STORAGE_KEY = "orbit-docs-tree";

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

export function initDocsPortal(): void {
  const shell = document.getElementById("docs-portal-shell");
  if (!shell) return;

  // 1. OS Shortcut label (Ctrl K vs ⌘ K)
  const kbdBadge = document.getElementById("docs-search-kbd");
  if (kbdBadge && typeof navigator !== "undefined" && /Mac|iPhone|iPad/i.test(navigator.userAgent)) {
    kbdBadge.textContent = "⌘ K";
  }

  // 2. Paper <-> Alpine Night Theme Toggle (persisted in localStorage)
  const themeBtn = document.getElementById("docs-theme-toggle");
  const applyTheme = (theme: "paper" | "night") => {
    shell.setAttribute("data-docs-theme", theme);
    themeBtn?.setAttribute("aria-pressed", theme === "night" ? "true" : "false");
  };
  try {
    const saved = localStorage.getItem(THEME_STORAGE_KEY);
    if (saved === "night" || saved === "paper") applyTheme(saved);
  } catch {
    // Ignore restricted storage
  }
  themeBtn?.addEventListener("click", () => {
    const next = shell.getAttribute("data-docs-theme") === "night" ? "paper" : "night";
    applyTheme(next);
    try {
      localStorage.setItem(THEME_STORAGE_KEY, next);
    } catch {}
  });

  // 3. Collapsible Sidebar Tree with sessionStorage persistence
  const treeToggles = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-tree-toggle]"));
  let savedTree: Record<string, boolean> = {};
  try {
    const raw = sessionStorage.getItem(TREE_STORAGE_KEY);
    if (raw) savedTree = JSON.parse(raw) as Record<string, boolean>;
  } catch {}

  const setGroupState = (id: string, open: boolean) => {
    document.querySelectorAll<HTMLButtonElement>(`[data-tree-toggle="${id}"]`).forEach((btn) => {
      btn.setAttribute("aria-expanded", open ? "true" : "false");
    });
    document.querySelectorAll<HTMLElement>(`[data-tree-panel="${id}"]`).forEach((panel) => {
      if (open) panel.removeAttribute("hidden");
      else panel.setAttribute("hidden", "");
    });
  };

  const currentLoc = window.location.pathname + window.location.search + window.location.hash;
  treeToggles.forEach((btn) => {
    const id = btn.dataset.treeToggle;
    if (!id) return;
    const panel = document.querySelector<HTMLElement>(`[data-tree-panel="${id}"]`);
    const containsActive = Boolean(
      panel?.querySelector(`[aria-current="page"]`) ||
        Array.from(panel?.querySelectorAll<HTMLAnchorElement>("a") || []).some((a) => currentLoc.endsWith(a.getAttribute("href") || "")),
    );
    if (containsActive) {
      setGroupState(id, true);
    } else if (typeof savedTree[id] === "boolean") {
      setGroupState(id, savedTree[id]);
    }

    btn.addEventListener("click", () => {
      const next = btn.getAttribute("aria-expanded") !== "true";
      setGroupState(id, next);
      savedTree[id] = next;
      try {
        sessionStorage.setItem(TREE_STORAGE_KEY, JSON.stringify(savedTree));
      } catch {}
    });
  });

  // Highlight active hash link cleanly inside sidebar
  const syncActiveSidebarHash = () => {
    const locFull = window.location.pathname + window.location.search + window.location.hash;
    document.querySelectorAll<HTMLAnchorElement>(".docs-tree-link").forEach((a) => {
      const href = a.getAttribute("href") || "";
      const exactMatch = href.includes("#") && locFull === href;
      a.classList.toggle("is-active-anchor", exactMatch);
    });
  };
  syncActiveSidebarHash();
  window.addEventListener("hashchange", syncActiveSidebarHash);

  // 4. Mobile Docs Tree Slide-Over Drawer
  const mobileDrawer = document.getElementById("docs-mobile-drawer");
  const mobileOpenBtn = document.getElementById("docs-mobile-tree-open");
  const mobileCloseBtn = document.getElementById("docs-mobile-tree-close");
  const setMobileDrawer = (open: boolean) => {
    if (!mobileDrawer) return;
    if (open) {
      mobileDrawer.removeAttribute("hidden");
      mobileOpenBtn?.setAttribute("aria-expanded", "true");
      mobileCloseBtn?.focus();
    } else {
      mobileDrawer.setAttribute("hidden", "");
      mobileOpenBtn?.setAttribute("aria-expanded", "false");
    }
  };
  mobileOpenBtn?.addEventListener("click", () => setMobileDrawer(true));
  mobileCloseBtn?.addEventListener("click", () => {
    setMobileDrawer(false);
    mobileOpenBtn?.focus();
  });
  mobileDrawer?.addEventListener("click", (e) => {
    if (e.target === mobileDrawer) setMobileDrawer(false);
  });
  mobileDrawer?.querySelectorAll("a").forEach((a) => {
    a.addEventListener("click", () => setMobileDrawer(false));
  });

  // 5. Instant Ctrl+K / Cmd+K Docs Search Modal
  const searchModal = document.getElementById("docs-search-modal");
  const searchInput = document.getElementById("docs-search-input") as HTMLInputElement | null;
  const searchResults = document.getElementById("docs-search-results");
  const searchCloseBtn = document.getElementById("docs-search-close");
  const searchOpenBtns = [
    document.getElementById("docs-search-open"),
    document.getElementById("docs-mobile-search-open"),
  ].filter(Boolean) as HTMLElement[];

  let cachedIndex: SearchEntry[] | null = null;
  let renderedMatches: SearchEntry[] = [];
  let selectedIdx = 0;

  async function ensureIndex(): Promise<SearchEntry[]> {
    if (cachedIndex) return cachedIndex;
    try {
      const res = await fetch("/docs/search-index.json");
      if (!res.ok) return [];
      const data = (await res.json()) as { items?: SearchEntry[] };
      cachedIndex = Array.isArray(data.items) ? data.items : [];
      return cachedIndex;
    } catch {
      return [];
    }
  }

  function scoreEntry(entry: SearchEntry, query: string): number {
    if (!query) return 1;
    const t = entry.title.toLowerCase();
    const s = entry.summary.toLowerCase();
    const k = entry.keywords.toLowerCase();
    const firstToken = t.split(/\s+/)[0] || "";
    if (entry.category === "Error" && firstToken === query) return 140;
    if (firstToken === query) return 120;
    if (t.startsWith(query)) return 100;
    if (t.includes(query)) return 60;
    if (k.includes(query)) return 30;
    if (s.includes(query)) return 15;
    return 0;
  }

  function renderResults(queryRaw: string) {
    if (!searchResults) return;
    const q = queryRaw.trim().toLowerCase();
    const source = cachedIndex || [];
    const scored = source
      .map((item) => ({ item, score: scoreEntry(item, q) }))
      .filter((x) => x.score > 0)
      .sort((a, b) => b.score - a.score)
      .slice(0, q ? 14 : 8)
      .map((x) => x.item);

    renderedMatches = scored;
    selectedIdx = 0;
    searchResults.textContent = "";

    if (scored.length === 0) {
      const empty = document.createElement("div");
      empty.style.padding = "1.15rem";
      empty.style.textAlign = "center";
      empty.style.fontSize = "0.875rem";
      empty.style.color = "var(--docs-muted)";

      const msg = document.createElement("p");
      msg.style.margin = "0 0 0.75rem";
      msg.textContent = `No matching guides, MCP tools, or error codes for "${queryRaw.trim()}".`;

      const fallbackLink = document.createElement("a");
      fallbackLink.href = "/docs/errors/";
      fallbackLink.className = "docs-cta-secondary";
      fallbackLink.textContent = "Browse all 53 Error Codes ->";

      empty.appendChild(msg);
      empty.appendChild(fallbackLink);
      searchResults.appendChild(empty);
      return;
    }

    scored.forEach((item, idx) => {
      const row = document.createElement("a");
      row.href = item.url;
      row.className = "docs-search-item";
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", idx === 0 ? "true" : "false");

      const left = document.createElement("div");
      left.style.minWidth = "0";

      const titleEl = document.createElement("div");
      titleEl.style.fontWeight = "600";
      titleEl.style.fontSize = "0.88rem";
      titleEl.textContent = item.title;

      const sumEl = document.createElement("div");
      sumEl.style.fontSize = "0.78rem";
      sumEl.style.color = "var(--docs-prose)";
      sumEl.style.marginTop = "0.15rem";
      sumEl.textContent = item.summary;

      left.appendChild(titleEl);
      left.appendChild(sumEl);

      const catEl = document.createElement("span");
      catEl.className = "docs-search-cat";
      catEl.textContent = item.category;

      row.appendChild(left);
      row.appendChild(catEl);
      row.addEventListener("click", () => closeSearch());
      searchResults.appendChild(row);
    });
  }

  function updateSelection(nextIdx: number) {
    if (!searchResults || renderedMatches.length === 0) return;
    selectedIdx = (nextIdx + renderedMatches.length) % renderedMatches.length;
    const rows = Array.from(searchResults.querySelectorAll<HTMLElement>(".docs-search-item"));
    rows.forEach((el, i) => {
      el.setAttribute("aria-selected", i === selectedIdx ? "true" : "false");
      if (i === selectedIdx) el.scrollIntoView({ block: "nearest" });
    });
  }

  async function openSearch() {
    if (!searchModal) return;
    searchModal.removeAttribute("hidden");
    searchInput?.focus();
    await ensureIndex();
    renderResults(searchInput?.value || "");
  }

  function closeSearch() {
    searchModal?.setAttribute("hidden", "");
  }

  searchOpenBtns.forEach((b) => b.addEventListener("click", () => void openSearch()));
  searchCloseBtn?.addEventListener("click", closeSearch);
  searchModal?.addEventListener("click", (e) => {
    if (e.target === searchModal) closeSearch();
  });

  searchInput?.addEventListener("input", () => {
    void ensureIndex().then(() => renderResults(searchInput.value));
  });
  searchInput?.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      updateSelection(selectedIdx + 1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      updateSelection(selectedIdx - 1);
    } else if (e.key === "Enter" && renderedMatches[selectedIdx]) {
      e.preventDefault();
      const targetUrl = renderedMatches[selectedIdx].url;
      closeSearch();
      window.location.assign(targetUrl);
    }
  });

  // 6. Ask AI Slide-Over Drawer
  const askDrawer = document.getElementById("docs-ask-ai-drawer");
  const askCloseBtn = document.getElementById("docs-ask-ai-close");
  const askOpenBtns = [
    document.getElementById("docs-ask-ai-open"),
    document.getElementById("docs-mobile-ask-ai-open"),
  ].filter(Boolean) as HTMLElement[];
  const copyPageCtxBtn = document.getElementById("docs-ai-copy-context") as HTMLButtonElement | null;
  const copyMcpBtn = document.getElementById("docs-ai-copy-mcp") as HTMLButtonElement | null;
  const qaBtns = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-ai-chip]"));
  const qaAnswerBox = document.getElementById("docs-ai-chip-answer");
  const qaAnswerTitle = document.getElementById("docs-ai-chip-title");
  const qaAnswerBody = document.getElementById("docs-ai-chip-body");
  const qaAnswerLink = document.getElementById("docs-ai-chip-link") as HTMLAnchorElement | null;

  const setAskOpen = (open: boolean) => {
    if (!askDrawer) return;
    if (open) {
      askDrawer.removeAttribute("hidden");
      askCloseBtn?.focus();
    } else {
      askDrawer.setAttribute("hidden", "");
    }
  };

  askOpenBtns.forEach((b) => b.addEventListener("click", () => setAskOpen(true)));
  askCloseBtn?.addEventListener("click", () => setAskOpen(false));
  askDrawer?.addEventListener("click", (e) => {
    if (e.target === askDrawer) setAskOpen(false);
  });

  copyPageCtxBtn?.addEventListener("click", async () => {
    const h1 = document.querySelector("h1")?.textContent?.trim() || document.title;
    const summary = document.querySelector<HTMLMetaElement>('meta[name="description"]')?.content || "";
    const prompt = `Read ORBIT's documentation for "${h1}" (${window.location.href}). Summary: ${summary}\nFull machine specification: ${window.location.origin}/llms-full.txt\nMachine error catalog: ${window.location.origin}/docs/errors.json`;
    const ok = await copyText(prompt);
    if (ok) {
      const prev = copyPageCtxBtn.textContent || "Copy Page Context for Your AI";
      copyPageCtxBtn.textContent = "Copied!";
      window.setTimeout(() => {
        copyPageCtxBtn.textContent = prev;
      }, 1500);
    }
  });

  copyMcpBtn?.addEventListener("click", async () => {
    const cmd = copyMcpBtn.dataset.mcpCmd || "";
    const ok = await copyText(cmd);
    if (ok) {
      const prev = copyMcpBtn.textContent || "Copy MCP Command";
      copyMcpBtn.textContent = "Copied!";
      window.setTimeout(() => {
        copyMcpBtn.textContent = prev;
      }, 1500);
    }
  });

  qaBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      qaBtns.forEach((b) => b.setAttribute("aria-pressed", b === btn ? "true" : "false"));
      if (qaAnswerBox && qaAnswerTitle && qaAnswerBody && qaAnswerLink) {
        qaAnswerTitle.textContent = btn.textContent?.trim() || "";
        qaAnswerBody.textContent = btn.dataset.aiAnswer || "";
        const href = btn.dataset.aiHref || "/docs/";
        qaAnswerLink.href = href;
        qaAnswerLink.textContent = btn.dataset.aiLinkLabel || "Open guide ->";
        qaAnswerBox.removeAttribute("hidden");
      }
    });
  });

  // Global keyboard shortcuts (Ctrl+K, Cmd+K, /, Esc)
  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (searchModal?.hasAttribute("hidden")) void openSearch();
      else closeSearch();
      return;
    }
    if (e.key === "/" && !isEditableElement(e.target) && searchModal?.hasAttribute("hidden")) {
      e.preventDefault();
      void openSearch();
      return;
    }
    if (e.key === "Escape") {
      if (searchModal && !searchModal.hasAttribute("hidden")) closeSearch();
      if (askDrawer && !askDrawer.hasAttribute("hidden")) setAskOpen(false);
      if (mobileDrawer && !mobileDrawer.hasAttribute("hidden")) setMobileDrawer(false);
    }
  });

  // 7. Right-Side "On This Page" Mini TOC Scroll-Spy
  const tocLinks = Array.from(document.querySelectorAll<HTMLAnchorElement>(".docs-toc-link"));
  if (tocLinks.length > 0 && "IntersectionObserver" in window) {
    const targets = tocLinks
      .map((l) => {
        const id = (l.getAttribute("href") || "").replace(/^#/, "");
        return id ? document.getElementById(id) : null;
      })
      .filter(Boolean) as HTMLElement[];

    const io = new IntersectionObserver(
      (entries) => {
        const visible = entries.find((e) => e.isIntersecting);
        if (!visible) return;
        const activeId = visible.target.id;
        tocLinks.forEach((l) => {
          l.classList.toggle("is-active", l.getAttribute("href") === `#${activeId}`);
        });
      },
      { rootMargin: "-72px 0px -70% 0px" },
    );
    targets.forEach((t) => io.observe(t));
  }
}
