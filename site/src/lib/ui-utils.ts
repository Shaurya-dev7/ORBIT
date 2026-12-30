// Reliable Clipboard helper (with textarea fallback for HTTP localhost)
// and scoped [data-tab-group] initializer with keyboard navigation.

export async function copyText(text: string): Promise<boolean> {
  if (!text) return false;
  try {
    if (
      typeof navigator !== "undefined" &&
      navigator.clipboard &&
      typeof navigator.clipboard.writeText === "function"
    ) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Clipboard API denied or unavailable in non-secure context
  }

  // Fallback for legacy/non-HTTPS environments without relying on deprecated execCommand typing
  if (typeof document === "undefined") return false;
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.left = "-9999px";
    ta.style.top = "0";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.focus();
    ta.select();
    const copyFn = (document as unknown as { execCommand?: (cmd: string) => boolean }).execCommand;
    const ok = typeof copyFn === "function" ? Boolean(copyFn.call(document, "copy")) : false;
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}

export function initTabGroups(root: ParentNode = document): void {
  const groups = Array.from(root.querySelectorAll<HTMLElement>("[data-tab-group]"));
  for (const group of groups) {
    const tabs = Array.from(group.querySelectorAll<HTMLButtonElement>('[role="tab"][data-tab]'));
    const panels = Array.from(group.querySelectorAll<HTMLElement>('[role="tabpanel"][data-panel]'));
    if (tabs.length === 0 || panels.length === 0) continue;

    let activeKey =
      tabs.find((t) => t.getAttribute("aria-selected") === "true")?.dataset.tab ||
      tabs[0].dataset.tab ||
      "";

    const activate = (key: string, focusTab = false) => {
      activeKey = key;
      for (const t of tabs) {
        const isSel = t.dataset.tab === key;
        t.classList.toggle("is-active", isSel);
        if (t.classList.contains("btn")) {
          t.classList.toggle("btn-primary", isSel);
          t.classList.toggle("btn-secondary", !isSel);
        }
        t.setAttribute("aria-selected", isSel ? "true" : "false");
        t.setAttribute("tabindex", isSel ? "0" : "-1");
        if (isSel && focusTab) t.focus();
      }
      for (const p of panels) {
        if (p.dataset.panel === key) {
          p.removeAttribute("hidden");
        } else {
          p.setAttribute("hidden", "");
        }
      }
    };

    tabs.forEach((tab, idx) => {
      tab.addEventListener("click", () => {
        if (tab.dataset.tab) activate(tab.dataset.tab, false);
      });
      tab.addEventListener("keydown", (e) => {
        let nextIdx = -1;
        if (e.key === "ArrowRight") nextIdx = (idx + 1) % tabs.length;
        else if (e.key === "ArrowLeft") nextIdx = (idx - 1 + tabs.length) % tabs.length;
        else if (e.key === "Home") nextIdx = 0;
        else if (e.key === "End") nextIdx = tabs.length - 1;
        if (nextIdx >= 0) {
          e.preventDefault();
          const nextKey = tabs[nextIdx].dataset.tab;
          if (nextKey) activate(nextKey, true);
        }
      });
    });

    const copyBtn = group.querySelector<HTMLButtonElement>("[data-copy-btn]");
    const copyStatus = group.querySelector<HTMLElement>("[data-copy-status]");
    if (copyBtn) {
      copyBtn.addEventListener("click", async () => {
        const activePanel = panels.find((p) => p.dataset.panel === activeKey) || panels[0];
        const raw = activePanel?.textContent || "";
        const text = raw.replace(/^\$\s?/gm, "").trim();
        const ok = await copyText(text);
        if (ok) {
          const prevLabel = copyBtn.textContent || "Copy";
          copyBtn.textContent = "Copied";
          if (copyStatus) copyStatus.textContent = "Snippet copied to clipboard.";
          window.setTimeout(() => {
            copyBtn.textContent = prevLabel;
          }, 1600);
        } else if (copyStatus) {
          copyStatus.textContent = "Clipboard unavailable.";
        }
      });
    }
  }
}
