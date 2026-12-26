import React, { useEffect, useRef, useState } from "react";
import { startSolarPreloaderCanvas } from "../lib/solar-preloader";

interface OrbitSolarPreloaderProps {
  label?: string;
}

export const OrbitSolarPreloader: React.FC<OrbitSolarPreloaderProps> = ({
  label = "ORBIT",
}) => {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [pct, setPct] = useState(12);

  useEffect(() => {
    const rootEl = rootRef.current;
    if (!rootEl) return;

    const reducedMotion =
      typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

    const ctrl = startSolarPreloaderCanvas(rootEl, canvasRef.current, reducedMotion);

    const start = performance.now();
    let raf = 0;
    const tick = (now: number) => {
      const elapsed = now - start;
      // Smoothly ease toward 94% while session/bootstrap is verifying
      const next = Math.min(94, Math.round(12 + 82 * (1 - Math.exp(-elapsed / 900))));
      setPct(next);
      if (next < 94) {
        raf = window.requestAnimationFrame(tick);
      }
    };
    raf = window.requestAnimationFrame(tick);

    return () => {
      if (raf) window.cancelAnimationFrame(raf);
      ctrl.unmount();
    };
  }, []);

  return (
    <div
      ref={rootRef}
      className="orbit-preloader"
      role="status"
      aria-live="polite"
      aria-label="Loading ORBIT Cloud environment"
    >
      <canvas ref={canvasRef} className="preloader-canvas" aria-hidden="true" />
      <div className="preloader-hud">
        <span className="preloader-label">{label}</span>
        <div className="preloader-bar-track" aria-hidden="true">
          <div className="preloader-bar-fill" style={{ width: `${pct}%` }} />
        </div>
        <span className="preloader-pct">{String(pct).padStart(2, "0")}%</span>
      </div>
    </div>
  );
};
