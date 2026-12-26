import { useEffect, useRef, useState } from "react";
import { ArrowLeft, Home } from "lucide-react";

export interface NotFoundPageProps {
  homeHref?: string;
}

export default function NotFoundPage({ homeHref = "/" }: NotFoundPageProps) {
  return (
    <div
      style={{
        width: "100%",
        minHeight: "100svh",
        background: "#08090c",
        overflow: "hidden",
        display: "flex",
        justifyContent: "center",
        alignItems: "center",
        position: "relative",
      }}
    >
      <CircleAnimation />
      <CharactersAnimation />
      <MessageDisplay homeHref={homeHref} />
    </div>
  );
}

function MessageDisplay({ homeHref }: { homeHref: string }) {
  const [isVisible, setIsVisible] = useState(false);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setIsVisible(true);
    }, 1100);
    return () => window.clearTimeout(timer);
  }, []);

  return (
    <div
      style={{
        position: "relative",
        zIndex: 30,
        display: "flex",
        flexDirection: "column",
        justifyContent: "center",
        alignItems: "center",
        width: "min(90%, 640px)",
        padding: "2rem 1.25rem",
        textAlign: "center",
        opacity: isVisible ? 1 : 0,
        transition: "opacity 500ms ease",
      }}
    >
      <h1
        style={{
          fontSize: "clamp(1.5rem, 3vw, 2.2rem)",
          fontWeight: 600,
          color: "#0a0d13",
          margin: "0 0 0.25rem",
          letterSpacing: "-0.02em",
        }}
      >
        Page Not Found
      </h1>
      <div
        style={{
          fontSize: "clamp(4.5rem, 11vw, 6.25rem)",
          fontWeight: 800,
          lineHeight: 1,
          color: "#0a0d13",
          margin: "0.25rem 0 0.75rem",
          fontVariantNumeric: "tabular-nums",
          letterSpacing: "-0.04em",
        }}
      >
        404
      </div>
      <p
        style={{
          fontSize: "0.95rem",
          lineHeight: 1.6,
          maxWidth: "46ch",
          color: "#2a3140",
          margin: "0 0 1.75rem",
        }}
      >
        The page you are looking for might have been removed, had its name changed, or is temporarily unavailable.
      </p>
      <div style={{ display: "flex", gap: "1rem", flexWrap: "wrap", justifyContent: "center" }}>
        <button
          id="not-found-back-btn"
          type="button"
          aria-label="Go back to previous page"
          onClick={() => {
            if (window.history.length > 1) {
              window.history.back();
            } else {
              window.location.assign(homeHref);
            }
          }}
          style={{
            color: "#0a0d13",
            background: "transparent",
            border: "2px solid #0a0d13",
            borderRadius: "6px",
            padding: "0.625rem 1.35rem",
            fontSize: "0.95rem",
            fontWeight: 600,
            display: "inline-flex",
            alignItems: "center",
            gap: "0.5rem",
            cursor: "pointer",
            minHeight: 44,
          }}
        >
          <ArrowLeft size={18} strokeWidth={1.75} aria-hidden="true" />
          <span>Go Back</span>
        </button>
        <a
          href={homeHref}
          style={{
            background: "#0a0d13",
            color: "#f4ead5",
            border: "2px solid #0a0d13",
            borderRadius: "6px",
            padding: "0.625rem 1.35rem",
            fontSize: "0.95rem",
            fontWeight: 600,
            display: "inline-flex",
            alignItems: "center",
            gap: "0.5rem",
            textDecoration: "none",
            minHeight: 44,
          }}
        >
          <Home size={18} strokeWidth={1.75} aria-hidden="true" />
          <span>Go Home</span>
        </a>
      </div>
    </div>
  );
}

interface FloatingBody {
  top?: string;
  bottom?: string;
  speedX: number;
  speedRotation?: number;
  radius: number;
  ring?: boolean;
}

const FLOATING_BODIES: FloatingBody[] = [
  { top: "6%", speedX: 1700, radius: 14 },
  { top: "16%", speedX: 3000, speedRotation: 2200, radius: 22, ring: true },
  { top: "28%", speedX: 4600, speedRotation: 1400, radius: 18 },
  { top: "40%", speedX: 2500, speedRotation: 1800, radius: 12 },
  { top: "58%", speedX: 2100, speedRotation: 900, radius: 20, ring: true },
];

function CharactersAnimation() {
  const containerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    if (reduced) return;

    const nodes = Array.from(el.querySelectorAll<HTMLElement>("[data-orbit-drifter]"));
    const animations: Animation[] = [];
    nodes.forEach((node, idx) => {
      const cfg = FLOATING_BODIES[idx];
      if (!cfg) return;
      animations.push(
        node.animate(
          [{ left: "105%" }, { left: "-15%" }],
          { duration: cfg.speedX, easing: "linear", fill: "forwards" },
        ),
      );
      if (cfg.speedRotation) {
        animations.push(
          node.animate(
            [{ transform: "rotate(0deg)" }, { transform: "rotate(-360deg)" }],
            { duration: cfg.speedRotation, iterations: Infinity, easing: "linear" },
          ),
        );
      }
    });

    return () => {
      for (const a of animations) a.cancel();
    };
  }, []);

  return (
    <div
      ref={containerRef}
      aria-hidden="true"
      style={{
        position: "absolute",
        inset: 0,
        zIndex: 20,
        pointerEvents: "none",
        overflow: "hidden",
      }}
    >
      {FLOATING_BODIES.map((body, idx) => (
        <svg
          key={idx}
          data-orbit-drifter
          width={body.radius * 3}
          height={body.radius * 3}
          viewBox="0 0 64 64"
          style={{
            position: "absolute",
            top: body.top,
            bottom: body.bottom,
            left: "105%",
            opacity: 0.22,
          }}
        >
          <circle cx="32" cy="32" r={body.radius} fill="none" stroke="#0a0d13" strokeWidth="2" />
          {body.ring && (
            <ellipse
              cx="32"
              cy="32"
              rx={body.radius * 1.4}
              ry={body.radius * 0.45}
              fill="none"
              stroke="#b4691e"
              strokeWidth="1.5"
              transform="rotate(-22 32 32)"
            />
          )}
        </svg>
      ))}
    </div>
  );
}

interface Circulo {
  x: number;
  y: number;
  size: number;
}

function CircleAnimation() {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const requestIdRef = useRef<number | undefined>(undefined);
  const timerRef = useRef(0);
  const circulosRef = useRef<Circulo[]>([]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const context = canvas.getContext("2d");
    if (!context) return;

    const initArr = () => {
      circulosRef.current = [];
      for (let i = 0; i < 280; i++) {
        const randomX =
          Math.floor(Math.random() * (canvas.width * 3 - canvas.width * 1.2 + 1)) +
          canvas.width * 1.2;
        const randomY =
          Math.floor(Math.random() * (canvas.height - canvas.height * -0.2 + 1)) +
          canvas.height * -0.2;
        const size = Math.max(1, canvas.width / 1000);
        circulosRef.current.push({ x: randomX, y: randomY, size });
      }
    };

    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    const setSize = () => {
      canvas.width = window.innerWidth;
      canvas.height = window.innerHeight;
    };
    setSize();

    if (reduced) {
      context.fillStyle = "#f7f6f2";
      context.fillRect(0, 0, canvas.width, canvas.height);
      return;
    }

    const draw = () => {
      timerRef.current += 1;
      context.setTransform(1, 0, 0, 1, 0, 0);
      const distanceX = canvas.width / 80;
      const growthRate = canvas.width / 1000;

      context.fillStyle = "#f7f6f2";
      context.clearRect(0, 0, canvas.width, canvas.height);

      for (const circulo of circulosRef.current) {
        context.beginPath();
        if (timerRef.current < 65) {
          circulo.x -= distanceX;
          circulo.size += growthRate;
        } else if (timerRef.current < 500) {
          circulo.x -= distanceX * 0.02;
          circulo.size += growthRate * 0.2;
        }
        context.arc(circulo.x, circulo.y, Math.max(0.5, circulo.size), 0, Math.PI * 2);
        context.fill();
      }

      if (timerRef.current > 500) {
        if (requestIdRef.current !== undefined) {
          cancelAnimationFrame(requestIdRef.current);
        }
        return;
      }
      requestIdRef.current = requestAnimationFrame(draw);
    };

    timerRef.current = 0;
    initArr();
    draw();

    const handleResize = () => {
      setSize();
      timerRef.current = 0;
      if (requestIdRef.current !== undefined) {
        cancelAnimationFrame(requestIdRef.current);
      }
      initArr();
      draw();
    };

    window.addEventListener("resize", handleResize);
    return () => {
      window.removeEventListener("resize", handleResize);
      if (requestIdRef.current !== undefined) {
        cancelAnimationFrame(requestIdRef.current);
      }
    };
  }, []);

  return (
    <canvas
      ref={canvasRef}
      aria-hidden="true"
      style={{
        position: "absolute",
        inset: 0,
        width: "100%",
        height: "100%",
        zIndex: 10,
      }}
    />
  );
}
