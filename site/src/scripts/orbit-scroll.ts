import gsap from "gsap";
import { ScrollTrigger } from "gsap/ScrollTrigger";
import type { WebGLController } from "./orbit-webgl";

gsap.registerPlugin(ScrollTrigger);

export function initScrollExperience(): void {
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const isMobileViewport = window.innerWidth < 768;

  // Use native browser scrolling (never hijack wheel/touch with Lenis) so scrolling
  // stays instant and never conflicts with CSS `overflow-x: clip` or `scroll-behavior`.
  const onNativeScroll = () => ScrollTrigger.update();
  window.addEventListener("scroll", onNativeScroll, { passive: true });

  const canvas = document.getElementById("orbit-webgl-canvas") as HTMLCanvasElement | null;
  let webgl: WebGLController | null = null;
  let heroOutProgress = 0;
  let servicesProgress = 0;
  let cloudProgress = 0;

  if (!isMobileViewport && !reducedMotion && canvas) {
    import("./orbit-webgl")
      .then(({ initWebGLStage }) => {
        webgl = initWebGLStage(canvas, reducedMotion);
        webgl?.setScrollState(heroOutProgress, servicesProgress, cloudProgress);
        ScrollTrigger.refresh();
      })
      .catch(() => {});
  }

  const worldStage = document.getElementById("mountain-world-stage");
  const skyImg = document.getElementById("sky-backdrop-img");
  const servicesBackdrop = document.getElementById("services-ridge-backdrop");
  const cloudFlareBackdrop = document.getElementById("cloud-flare-backdrop");
  const mountainWrap = document.getElementById("mountain-foreground-wrap");
  const flareWash = document.getElementById("golden-flare-wash");
  const heroLetters = Array.from(document.querySelectorAll<HTMLElement>(".hero-orbit-letter"));

  ScrollTrigger.create({
    trigger: "#hero",
    start: "top top",
    end: "bottom top",
    scrub: true,
    onUpdate: (self) => {
      heroOutProgress = self.progress;
      webgl?.setScrollState(heroOutProgress, servicesProgress, cloudProgress);

      if (skyImg) {
        skyImg.style.transform = `scale(${1.06 + self.progress * 0.05}) translate3d(0, ${-self.progress * 3}vh, 0)`;
      }
      if (mountainWrap) {
        mountainWrap.style.transform = `translate3d(0, ${self.progress * 36}vh, 0) scale(${1 + self.progress * 0.04})`;
        mountainWrap.style.opacity = `${Math.max(0, 1 - self.progress * 1.15)}`;
      }
      if (!webgl) {
        const staggers = [-22, 18, -6, 24, -26];
        heroLetters.forEach((el, idx) => {
          el.style.transform = `translate3d(0, ${staggers[idx] * self.progress}px, 0)`;
          el.style.opacity = `${Math.max(0, 1 - self.progress * 1.25)}`;
        });
      }
    },
  });

  ScrollTrigger.create({
    trigger: "#services",
    start: "top bottom",
    end: "bottom top",
    scrub: true,
    onUpdate: (self) => {
      servicesProgress = self.progress;
      webgl?.setScrollState(heroOutProgress, servicesProgress, cloudProgress);
      if (servicesBackdrop) {
        const baseMax = webgl ? 0.42 : 0.92;
        const bell = Math.sin(Math.min(1, self.progress) * Math.PI);
        servicesBackdrop.style.opacity = `${(bell * baseMax).toFixed(3)}`;
        servicesBackdrop.style.transform = `scale(${(1.06 + self.progress * 0.04).toFixed(4)})`;
      }
    },
  });

  ScrollTrigger.create({
    trigger: "#cloud",
    start: "top center",
    end: "bottom top",
    scrub: true,
    onUpdate: (self) => {
      cloudProgress = self.progress;
      webgl?.setScrollState(heroOutProgress, servicesProgress, cloudProgress);
      if (cloudFlareBackdrop) {
        const opPlate = Math.min(0.72, self.progress * 1.1) * (1 - Math.max(0, (self.progress - 0.55) * 1.8));
        cloudFlareBackdrop.style.opacity = `${Math.max(0, opPlate).toFixed(3)}`;
        cloudFlareBackdrop.style.transform = `scale(${(1.06 + self.progress * 0.05).toFixed(4)})`;
      }
      if (flareWash) {
        flareWash.style.opacity = `${Math.min(0.28, self.progress * 0.35).toFixed(3)}`;
      }
    },
  });

  ScrollTrigger.create({
    trigger: "#features",
    start: "top bottom",
    onEnter: () => {
      webgl?.setActive(false);
      worldStage?.classList.add("is-paused");
    },
    onLeaveBack: () => {
      webgl?.setActive(true);
      worldStage?.classList.remove("is-paused");
    },
  });

  const onHeroMouse = (e: PointerEvent) => {
    if (reducedMotion || heroOutProgress > 0.3) return;
    const nx = e.clientX / Math.max(1, window.innerWidth) - 0.5;
    const ny = e.clientY / Math.max(1, window.innerHeight) - 0.5;
    if (mountainWrap) {
      mountainWrap.style.transform = `translate3d(${-nx * 14}px, ${-ny * 8}px, 0)`;
    }
  };
  window.addEventListener("pointermove", onHeroMouse, { passive: true });

  const startTime = performance.now();
  const tick = () => {
    const nowMs = performance.now();
    webgl?.renderFrame((nowMs - startTime) * 0.001);
  };
  if (!isMobileViewport && !reducedMotion && canvas) {
    gsap.ticker.add(tick);
    gsap.ticker.lagSmoothing(0);
  }

  ScrollTrigger.refresh();

  window.addEventListener(
    "pagehide",
    () => {
      gsap.ticker.remove(tick);
      window.removeEventListener("scroll", onNativeScroll);
      window.removeEventListener("pointermove", onHeroMouse);
      ScrollTrigger.getAll().forEach((st) => st.kill());
      webgl?.dispose();
    },
    { once: true },
  );
}
