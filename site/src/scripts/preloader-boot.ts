function initPreloader(): void {
  const preloaderEl = document.getElementById("orbit-preloader");
  const canvas = document.getElementById("orbit-preloader-canvas") as HTMLCanvasElement | null;
  const fillEl = document.getElementById("orbit-loader-bar");
  const pctEl = document.getElementById("orbit-loader-pct");
  if (!preloaderEl) return;

  if (fillEl) fillEl.style.width = "100%";
  if (pctEl) pctEl.textContent = "100%";
  preloaderEl.classList.add("is-blooming", "is-done");
  preloaderEl.setAttribute("aria-hidden", "true");
  preloaderEl.setAttribute("inert", "");
  canvas?.remove();
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", initPreloader, { once: true });
} else {
  initPreloader();
}
