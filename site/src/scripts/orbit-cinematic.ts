function initOverlays() {
  const menuOverlay = document.getElementById("menu-overlay");
  const hamburgerBtn = document.getElementById("hamburger-menu-btn");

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

  hamburgerBtn?.addEventListener("click", (e) => {
    e.stopPropagation();
    if (menuOverlay?.hidden) openMenu();
    else closeMenu();
  });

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

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape" && menuOverlay && !menuOverlay.hidden) {
      closeMenu();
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
    if ("requestIdleCallback" in window) {
      window.requestIdleCallback(() => loadScrollEnhancements(), { timeout: 300 });
    } else {
      globalThis.setTimeout(loadScrollEnhancements, 120);
    }
    for (const evt of ["scroll", "wheel", "touchstart", "pointermove", "keydown", "click"] as const) {
      window.addEventListener(evt, loadScrollEnhancements, { once: true, passive: true });
    }
  }

  window.addEventListener(
    "pagehide",
    () => {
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
