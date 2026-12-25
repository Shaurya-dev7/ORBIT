function copyToClipboard(text: string): Promise<boolean> {
  if (navigator.clipboard?.writeText) {
    return navigator.clipboard.writeText(text).then(
      () => true,
      () => false,
    );
  }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.setAttribute("readonly", "");
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch {
    ok = false;
  }
  ta.remove();
  return Promise.resolve(ok);
}

function initOverlays() {
  const menuOverlay = document.getElementById("menu-overlay");
  const hamburgerBtn = document.getElementById("hamburger-menu-btn");
  const closeMenuBtn = document.getElementById("close-menu-btn");

  const deployModal = document.getElementById("deploy-modal");
  const closeDeployBtn = document.getElementById("close-deploy-btn");
  const deployCopyBtn = document.getElementById("deploy-copy-btn");

  const benchDrawer = document.getElementById("benchmark-drawer");
  const closeBenchBtn = document.getElementById("close-benchmark-btn");

  const isMobileViewport = () => window.innerWidth < 768;

  const setExpanded = (open: boolean) => {
    hamburgerBtn?.setAttribute("aria-expanded", open ? "true" : "false");
  };

  if (menuOverlay && isMobileViewport()) {
    menuOverlay.hidden = true;
    setExpanded(false);
  }

  const openMenu = () => {
    if (!menuOverlay) return;
    menuOverlay.hidden = false;
    setExpanded(true);
    menuOverlay.querySelector<HTMLElement>("a")?.focus();
  };

  const closeMenu = () => {
    if (!menuOverlay || !isMobileViewport()) return;
    menuOverlay.hidden = true;
    setExpanded(false);
  };

  const openDeploy = () => {
    if (!deployModal) return;
    closeMenu();
    deployModal.hidden = false;
    closeDeployBtn?.focus();
  };

  const closeDeploy = () => {
    if (!deployModal) return;
    deployModal.hidden = true;
  };

  const selectBenchmarkTab = (key: string) => {
    const panels = benchDrawer?.querySelectorAll<HTMLElement>("[data-bench-panel]") ?? [];
    const tabs = benchDrawer?.querySelectorAll<HTMLElement>("[data-bench-tab]") ?? [];
    panels.forEach((p) => {
      p.hidden = p.dataset.benchPanel !== key;
    });
    tabs.forEach((t) => {
      const active = t.dataset.benchTab === key;
      t.classList.toggle("is-active", active);
      t.setAttribute("aria-selected", active ? "true" : "false");
    });
  };

  const openBenchDrawer = (key: string) => {
    if (!benchDrawer) return;
    selectBenchmarkTab(key || "gauntlet");
    benchDrawer.hidden = false;
    closeBenchBtn?.focus();
  };

  const closeBenchDrawer = () => {
    if (!benchDrawer) return;
    benchDrawer.hidden = true;
  };

  hamburgerBtn?.addEventListener("click", (e) => {
    e.stopPropagation();
    if (menuOverlay?.hidden) openMenu();
    else closeMenu();
  });
  closeMenuBtn?.addEventListener("click", closeMenu);

  const onOutsideClick = (e: MouseEvent) => {
    if (!menuOverlay || menuOverlay.hidden) return;
    const target = e.target as Node | null;
    if (target && !menuOverlay.contains(target) && !hamburgerBtn?.contains(target)) {
      closeMenu();
    }
  };
  document.addEventListener("click", onOutsideClick);

  menuOverlay?.querySelectorAll<HTMLAnchorElement>("a[href]").forEach((anchor) => {
    anchor.addEventListener("click", () => closeMenu());
  });

  document.querySelectorAll<HTMLElement>("[data-open-deploy]").forEach((el) => {
    el.addEventListener("click", openDeploy);
  });
  closeDeployBtn?.addEventListener("click", closeDeploy);
  deployModal?.addEventListener("click", (e) => {
    if (e.target === deployModal) closeDeploy();
  });

  document.querySelectorAll<HTMLElement>("[data-open-benchmark]").forEach((el) => {
    el.addEventListener("click", () => {
      openBenchDrawer(el.dataset.openBenchmark ?? "gauntlet");
    });
  });
  closeBenchBtn?.addEventListener("click", closeBenchDrawer);
  benchDrawer?.addEventListener("click", (e) => {
    if (e.target === benchDrawer) closeBenchDrawer();
  });
  benchDrawer?.querySelectorAll<HTMLElement>("[data-bench-tab]").forEach((tab) => {
    tab.addEventListener("click", () => {
      selectBenchmarkTab(tab.dataset.benchTab ?? "gauntlet");
    });
  });

  const sdkTabs = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-deploy-tab]"));
  const sdkPanels = Array.from(document.querySelectorAll<HTMLElement>("[data-deploy-panel]"));

  const activateSdkTab = (tabName: string) => {
    sdkTabs.forEach((btn) => {
      const active = btn.dataset.deployTab === tabName;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
      btn.tabIndex = active ? 0 : -1;
    });
    sdkPanels.forEach((panel) => {
      panel.hidden = panel.dataset.deployPanel !== tabName;
    });
  };

  sdkTabs.forEach((btn, idx) => {
    btn.addEventListener("click", () => activateSdkTab(btn.dataset.deployTab ?? "cli"));
    btn.addEventListener("keydown", (e) => {
      if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
        e.preventDefault();
        const nextIdx =
          e.key === "ArrowRight" ? (idx + 1) % sdkTabs.length : (idx - 1 + sdkTabs.length) % sdkTabs.length;
        const targetBtn = sdkTabs[nextIdx];
        if (targetBtn) {
          activateSdkTab(targetBtn.dataset.deployTab ?? "cli");
          targetBtn.focus();
        }
      }
    });
  });

  deployCopyBtn?.addEventListener("click", async () => {
    const activePanel = sdkPanels.find((p) => !p.hidden);
    const codeText = activePanel?.querySelector("pre")?.textContent ?? "";
    if (!codeText.trim()) return;
    await copyToClipboard(codeText.trim());
    const prev = deployCopyBtn.textContent ?? "Copy";
    deployCopyBtn.textContent = "Copied";
    window.setTimeout(() => {
      deployCopyBtn.textContent = prev;
    }, 1500);
  });

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      if (menuOverlay && !menuOverlay.hidden) closeMenu();
      if (deployModal && !deployModal.hidden) closeDeploy();
      if (benchDrawer && !benchDrawer.hidden) closeBenchDrawer();
    }
  };
  document.addEventListener("keydown", onKeyDown);

  return () => {
    document.removeEventListener("keydown", onKeyDown);
    document.removeEventListener("click", onOutsideClick);
  };
}

function bootstrap(): void {
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const cleanupOverlays = initOverlays();

  // Subtle GPU-only scroll-reveal for .feature-reveal bands
  const revealEls = Array.from(document.querySelectorAll<HTMLElement>(".feature-reveal"));
  if (reducedMotion || !("IntersectionObserver" in window)) {
    revealEls.forEach((el) => el.classList.add("is-visible"));
  } else {
    const revealObs = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) {
            entry.target.classList.add("is-visible");
            revealObs.unobserve(entry.target);
          }
        }
      },
      { rootMargin: "0px 0px -8% 0px", threshold: 0.05 },
    );
    revealEls.forEach((el) => revealObs.observe(el));
  }

  // Band 05 copyable 2-line quickstart snippet
  const stackCopyBtn = document.getElementById("stack-copy-btn");
  const stackPre = document.getElementById("stack-snippet-pre");
  stackCopyBtn?.addEventListener("click", async () => {
    const txt = stackPre?.textContent?.trim() ?? "";
    if (!txt) return;
    await copyToClipboard(txt);
    const prev = stackCopyBtn.textContent ?? "Copy";
    stackCopyBtn.textContent = "Copied";
    window.setTimeout(() => {
      stackCopyBtn.textContent = prev;
    }, 1400);
  });

  // Mobile (< 768px) Horizontal Scroll-Snap Benchmark Carousel Controls
  const stackEl = document.getElementById("benchmark-panels-stack");
  const slideBtns = Array.from(document.querySelectorAll<HTMLButtonElement>(".bench-pill-btn"));
  const prevBtn = document.getElementById("bench-prev-btn");
  const nextBtn = document.getElementById("bench-next-btn");
  let activeSlide = 0;

  const setSlideIndicator = (idx: number) => {
    activeSlide = Math.max(0, Math.min(2, idx));
    slideBtns.forEach((btn, i) => {
      const match = i === activeSlide;
      btn.classList.toggle("is-active", match);
      btn.setAttribute("aria-selected", match ? "true" : "false");
    });
  };

  const scrollToSlide = (idx: number) => {
    const clamped = Math.max(0, Math.min(2, idx));
    setSlideIndicator(clamped);
    if (stackEl) {
      stackEl.scrollTo({ left: clamped * stackEl.clientWidth, behavior: reducedMotion ? "auto" : "smooth" });
    }
  };

  slideBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      scrollToSlide(Number(btn.dataset.slide ?? "0"));
    });
  });
  prevBtn?.addEventListener("click", () => scrollToSlide(activeSlide - 1));
  nextBtn?.addEventListener("click", () => scrollToSlide(activeSlide + 1));

  const onStackScroll = () => {
    if (!stackEl || stackEl.clientWidth <= 0) return;
    const idx = Math.round(stackEl.scrollLeft / stackEl.clientWidth);
    if (idx !== activeSlide) setSlideIndicator(idx);
  };
  stackEl?.addEventListener("scroll", onStackScroll, { passive: true });

  // Defer heavy GSAP / Lenis / WebGL bundle until first user interaction (TBT -> 0ms)
  let scrollLoaded = false;
  const loadScrollEnhancements = () => {
    if (scrollLoaded) return;
    scrollLoaded = true;
    for (const evt of ["scroll", "wheel", "touchstart", "pointermove", "keydown", "click"] as const) {
      window.removeEventListener(evt, loadScrollEnhancements);
    }
    import("./orbit-scroll")
      .then(({ initScrollExperience }) => initScrollExperience())
      .catch(() => {});
  };

  if (window.scrollY > 10) {
    loadScrollEnhancements();
  } else {
    for (const evt of ["scroll", "wheel", "touchstart", "pointermove", "keydown", "click"] as const) {
      window.addEventListener(evt, loadScrollEnhancements, { once: true, passive: true });
    }
  }

  window.addEventListener(
    "pagehide",
    () => {
      stackEl?.removeEventListener("scroll", onStackScroll);
      cleanupOverlays();
    },
    { once: true },
  );
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", bootstrap, { once: true });
} else {
  bootstrap();
}
