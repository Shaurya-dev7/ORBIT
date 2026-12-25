export interface SolarPreloaderController {
  setProgress: (fraction: number) => void;
  triggerSolarBloom: () => void;
  unmount: () => void;
}

interface Star {
  nx: number;
  ny: number;
  radius: number;
  baseAlpha: number;
  speed: number;
  phase: number;
  color: string;
  bright?: boolean;
}

interface PlanetSpec {
  name: string;
  rRatio: number;
  planetR: number;
  speed: number;
  angle0: number;
  atmoColor?: string;
  hasMoon?: boolean;
  hasRing?: boolean;
  sprite: HTMLCanvasElement | null;
}

const AXIS_ANGLE = (-14 * Math.PI) / 180;
const COS_AXIS = Math.cos(AXIS_ANGLE);
const SIN_AXIS = Math.sin(AXIS_ANGLE);
const TILT_Y = 0.34;
const COSMOS_BG = "#040507";
const TRAIL_RAD = (24 * Math.PI) / 180;

// Deterministic PRNG so crater/band textures stay natural and reproducible across builds
function mulberry32(seed: number) {
  let a = seed;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function buildPlanetTexture(
  kind: "mercury" | "venus" | "earth" | "mars" | "jupiter" | "saturn",
): HTMLCanvasElement | null {
  if (typeof document === "undefined") return null;
  const size = 48;
  const half = size / 2;
  const c = document.createElement("canvas");
  c.width = size;
  c.height = size;
  const g = c.getContext("2d");
  if (!g) return null;

  const rng = mulberry32(kind.charCodeAt(0) * 997 + kind.length * 37);

  g.save();
  g.beginPath();
  g.arc(half, half, half - 1, 0, Math.PI * 2);
  g.clip();

  if (kind === "mercury") {
    g.fillStyle = "#8C919B";
    g.fillRect(0, 0, size, size);
    for (let i = 0; i < 12; i++) {
      const x = rng() * size;
      const y = rng() * size;
      const r = 1.5 + rng() * 6.5;
      g.fillStyle = rng() > 0.45 ? "rgba(56,60,68,0.42)" : "rgba(210,214,220,0.28)";
      g.beginPath();
      g.arc(x, y, r, 0, Math.PI * 2);
      g.fill();
    }
  } else if (kind === "venus") {
    const vg = g.createLinearGradient(0, 0, 0, size);
    vg.addColorStop(0, "#C9B084");
    vg.addColorStop(0.28, "#E6D5B3");
    vg.addColorStop(0.55, "#CEB487");
    vg.addColorStop(0.8, "#E3D2AE");
    vg.addColorStop(1, "#B3996B");
    g.fillStyle = vg;
    g.fillRect(0, 0, size, size);
    for (let i = 0; i < 14; i++) {
      g.fillStyle = "rgba(255, 245, 224, 0.14)";
      g.beginPath();
      g.ellipse(rng() * size, rng() * size, 18 + rng() * 22, 3 + rng() * 5, 0.08, 0, Math.PI * 2);
      g.fill();
    }
  } else if (kind === "earth") {
    const og = g.createRadialGradient(half * 0.85, half * 0.8, 4, half, half, half);
    og.addColorStop(0, "#2E6A9E");
    og.addColorStop(0.65, "#19436D");
    og.addColorStop(1, "#0E2744");
    g.fillStyle = og;
    g.fillRect(0, 0, size, size);
    // Subtle continental masses
    g.fillStyle = "rgba(92, 132, 92, 0.72)";
    for (let i = 0; i < 9; i++) {
      g.beginPath();
      g.ellipse(18 + rng() * 60, 18 + rng() * 60, 6 + rng() * 14, 4 + rng() * 10, rng() * 2, 0, Math.PI * 2);
      g.fill();
    }
    // Delicate swirling cloud streaks
    for (let i = 0; i < 14; i++) {
      g.fillStyle = "rgba(242, 247, 255, 0.36)";
      g.beginPath();
      g.ellipse(rng() * size, 10 + rng() * 76, 12 + rng() * 20, 2 + rng() * 3.5, -0.1, 0, Math.PI * 2);
      g.fill();
    }
  } else if (kind === "mars") {
    const mg = g.createRadialGradient(half * 0.8, half * 0.8, 4, half, half, half);
    mg.addColorStop(0, "#D37952");
    mg.addColorStop(0.65, "#A85231");
    mg.addColorStop(1, "#6C301A");
    g.fillStyle = mg;
    g.fillRect(0, 0, size, size);
    for (let i = 0; i < 16; i++) {
      g.fillStyle = rng() > 0.5 ? "rgba(74, 29, 14, 0.34)" : "rgba(232, 162, 120, 0.2)";
      g.beginPath();
      g.ellipse(rng() * size, rng() * size, 6 + rng() * 14, 4 + rng() * 8, rng(), 0, Math.PI * 2);
      g.fill();
    }
    // Subtle polar ice-cap highlight
    g.fillStyle = "rgba(248, 240, 232, 0.48)";
    g.beginPath();
    g.ellipse(half, 7, 14, 4, 0, 0, Math.PI * 2);
    g.fill();
  } else if (kind === "jupiter") {
    const jg = g.createLinearGradient(0, 0, 0, size);
    jg.addColorStop(0, "#8E7559");
    jg.addColorStop(0.18, "#DFCDB1");
    jg.addColorStop(0.32, "#B37E56");
    jg.addColorStop(0.47, "#EADAC1");
    jg.addColorStop(0.58, "#C28A5B");
    jg.addColorStop(0.74, "#DCC9AB");
    jg.addColorStop(0.88, "#9D7B59");
    jg.addColorStop(1, "#6D5640");
    g.fillStyle = jg;
    g.fillRect(0, 0, size, size);
    // Subtle Great Red Spot vortex
    g.fillStyle = "rgba(182, 92, 58, 0.62)";
    g.beginPath();
    g.ellipse(half + 12, half + 11, 9.5, 5.2, -0.05, 0, Math.PI * 2);
    g.fill();
  } else if (kind === "saturn") {
    const sg = g.createLinearGradient(0, 0, 0, size);
    sg.addColorStop(0, "#AE9972");
    sg.addColorStop(0.25, "#E7D7B7");
    sg.addColorStop(0.5, "#CBB489");
    sg.addColorStop(0.75, "#E2D1AD");
    sg.addColorStop(1, "#9B8762");
    g.fillStyle = sg;
    g.fillRect(0, 0, size, size);
  }

  // Subtle limb darkening around sphere perimeter so sphere has 3D roundness
  const limb = g.createRadialGradient(half, half, half * 0.48, half, half, half);
  limb.addColorStop(0, "rgba(0,0,0,0)");
  limb.addColorStop(0.82, "rgba(4,6,10,0.28)");
  limb.addColorStop(1, "rgba(4,6,10,0.68)");
  g.fillStyle = limb;
  g.fillRect(0, 0, size, size);

  g.restore();
  return c;
}

function createStars(count: number): Star[] {
  const stars: Star[] = [];
  for (let i = 0; i < count; i++) {
    const isBright = i < 16;
    stars.push({
      nx: Math.random(),
      ny: Math.random(),
      radius: isBright ? 0.95 + Math.random() * 0.55 : 0.35 + Math.random() * 0.65,
      baseAlpha: isBright ? 0.48 + Math.random() * 0.3 : 0.14 + Math.random() * 0.4,
      speed: 0.55 + Math.random() * 1.45,
      phase: Math.random() * Math.PI * 2,
      color: Math.random() < 0.84 ? "#E8EDF5" : "#F4EAD5",
      bright: isBright,
    });
  }
  return stars;
}

function projectOrbitPoint(R: number, theta: number, cx: number, cy: number) {
  const localX = Math.cos(theta) * R;
  const localY = Math.sin(theta) * R * TILT_Y;
  const depth = Math.sin(theta); // -1 = far side behind Sun, +1 = near side in front of Sun
  return {
    x: cx + localX * COS_AXIS - localY * SIN_AXIS,
    y: cy + localX * SIN_AXIS + localY * COS_AXIS,
    depth,
  };
}

export function startSolarPreloaderCanvas(
  preloaderEl: HTMLElement,
  canvas: HTMLCanvasElement | null,
  reducedMotion: boolean,
): SolarPreloaderController {
  let stopped = false;
  let rafId = 0;
  let ro: ResizeObserver | null = null;
  let bloomStartedAt: number | null = null;

  if (!canvas) {
    return {
      setProgress: () => {},
      triggerSolarBloom: () => {},
      unmount: () => {
        stopped = true;
      },
    };
  }

  const ctx = canvas.getContext("2d");
  if (!ctx) {
    return {
      setProgress: () => {},
      triggerSolarBloom: () => {},
      unmount: () => {
        stopped = true;
      },
    };
  }

  const planets: PlanetSpec[] = [
    { name: "Mercury", rRatio: 0.22, planetR: 3.1, speed: 1.42, angle0: 0.55, sprite: buildPlanetTexture("mercury") },
    { name: "Venus", rRatio: 0.32, planetR: 4.9, speed: 1.02, angle0: 2.35, atmoColor: "rgba(244, 224, 180, 0.35)", sprite: buildPlanetTexture("venus") },
    { name: "Earth", rRatio: 0.44, planetR: 5.8, speed: 0.76, angle0: 4.1, atmoColor: "rgba(116, 185, 255, 0.48)", hasMoon: true, sprite: buildPlanetTexture("earth") },
    { name: "Mars", rRatio: 0.56, planetR: 4.3, speed: 0.56, angle0: 1.15, atmoColor: "rgba(218, 130, 92, 0.25)", sprite: buildPlanetTexture("mars") },
    { name: "Jupiter", rRatio: 0.74, planetR: 9.6, speed: 0.34, angle0: 3.45, atmoColor: "rgba(232, 206, 168, 0.22)", sprite: buildPlanetTexture("jupiter") },
    { name: "Saturn", rRatio: 0.94, planetR: 8.0, speed: 0.22, angle0: 5.5, atmoColor: "rgba(238, 220, 184, 0.22)", hasRing: true, sprite: buildPlanetTexture("saturn") },
  ];

  const stars = createStars(90);
  let viewW = window.innerWidth;
  let viewH = window.innerHeight;

  const updateCanvasSize = () => {
    const rect = preloaderEl.getBoundingClientRect();
    viewW = Math.max(1, rect.width || window.innerWidth);
    viewH = Math.max(1, rect.height || window.innerHeight);
    const dpr = viewW < 768 ? 1 : Math.min(window.devicePixelRatio || 1, 1.5);
    canvas.width = Math.max(1, Math.floor(viewW * dpr));
    canvas.height = Math.max(1, Math.floor(viewH * dpr));
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  };

  updateCanvasSize();
  if (typeof ResizeObserver !== "undefined") {
    ro = new ResizeObserver(updateCanvasSize);
    ro.observe(preloaderEl);
  } else {
    globalThis.addEventListener("resize", updateCanvasSize);
  }

  const drawOrbitHalf = (cx: number, cy: number, R: number, startAngle: number, endAngle: number, alpha: number) => {
    ctx.save();
    ctx.translate(cx, cy);
    ctx.rotate(AXIS_ANGLE);
    ctx.beginPath();
    ctx.ellipse(0, 0, R, R * TILT_Y, 0, startAngle, endAngle);
    ctx.strokeStyle = `rgba(244, 234, 213, ${alpha})`;
    ctx.lineWidth = 0.9;
    ctx.stroke();
    ctx.restore();
  };

  const drawMotionTrail = (cx: number, cy: number, R: number, theta: number, frontSide: boolean) => {
    const segments = 10;
    for (let i = 0; i < segments; i++) {
      const f0 = i / segments;
      const f1 = (i + 1) / segments;
      const a0 = theta - TRAIL_RAD * (1 - f0);
      const a1 = theta - TRAIL_RAD * (1 - f1);
      const midDepth = Math.sin((a0 + a1) * 0.5);
      if (frontSide ? midDepth < 0 : midDepth >= 0) continue;

      const p0 = projectOrbitPoint(R, a0, cx, cy);
      const p1 = projectOrbitPoint(R, a1, cx, cy);
      ctx.beginPath();
      ctx.moveTo(p0.x, p0.y);
      ctx.lineTo(p1.x, p1.y);
      ctx.strokeStyle = `rgba(244, 234, 213, ${(f1 * 0.2).toFixed(3)})`;
      ctx.lineWidth = 0.95;
      ctx.stroke();
    }
  };

  const drawSun = (cx: number, cy: number, unit: number, timeSec: number, bloomP: number) => {
    const sunR = unit * 0.095;
    const pulse = 1 + Math.sin(timeSec * 1.4) * 0.015;
    const easedBloom = bloomP > 0 ? Math.pow(bloomP, 1.55) : 0;
    const coreR = sunR * (pulse + easedBloom * 22);
    const wideAtmosphereR = sunR * 5.4 * (1 + easedBloom * 14);

    // Wide celestial corona haze (soft warm amber-gold atmospheric scattering)
    const outerHaze = ctx.createRadialGradient(cx, cy, coreR * 0.4, cx, cy, wideAtmosphereR);
    outerHaze.addColorStop(0, `rgba(255, 248, 224, ${Math.min(1, 0.85 + easedBloom * 0.15)})`);
    outerHaze.addColorStop(0.18, `rgba(253, 216, 108, ${Math.min(1, 0.36 + easedBloom * 0.64)})`);
    outerHaze.addColorStop(0.45, `rgba(229, 148, 56, ${Math.min(0.95, 0.12 + easedBloom * 0.85)})`);
    outerHaze.addColorStop(1, "rgba(229, 148, 56, 0)");
    ctx.beginPath();
    ctx.arc(cx, cy, wideAtmosphereR, 0, Math.PI * 2);
    ctx.fillStyle = outerHaze;
    ctx.fill();

    // Subtle horizontal optical lens filament through the Sun
    if (easedBloom < 0.4) {
      const flare = ctx.createLinearGradient(cx - sunR * 4.5, cy, cx + sunR * 4.5, cy);
      flare.addColorStop(0, "rgba(255, 245, 214, 0)");
      flare.addColorStop(0.5, "rgba(255, 245, 214, 0.09)");
      flare.addColorStop(1, "rgba(255, 245, 214, 0)");
      ctx.fillStyle = flare;
      ctx.fillRect(cx - sunR * 4.5, cy - 1, sunR * 9, 2);
    }

    // Photosphere with genuine physical limb darkening (white-hot center -> golden photosphere -> soft copper limb)
    const photo = ctx.createRadialGradient(cx - coreR * 0.12, cy - coreR * 0.12, coreR * 0.05, cx, cy, coreR * 1.04);
    photo.addColorStop(0, "#FFFFFF");
    photo.addColorStop(0.42, "#FFF5D4");
    photo.addColorStop(0.76, "#FAD06C");
    photo.addColorStop(0.93, "#E58E2E");
    photo.addColorStop(1, "rgba(204, 96, 20, 0)");
    ctx.beginPath();
    ctx.arc(cx, cy, coreR * 1.04, 0, Math.PI * 2);
    ctx.fillStyle = photo;
    ctx.fill();
  };

  const drawSaturnRings = (
    r: number,
    ux: number,
    uy: number,
    frontHalf: boolean,
  ) => {
    const startA = frontHalf ? 0 : Math.PI;
    const endA = frontHalf ? Math.PI : Math.PI * 2;
    ctx.save();
    ctx.rotate(AXIS_ANGLE + 0.12);

    // Outer A-ring
    ctx.beginPath();
    ctx.ellipse(0, 0, r * 2.28, r * 0.66, 0, startA, endA);
    ctx.strokeStyle = frontHalf ? "rgba(222, 206, 174, 0.56)" : "rgba(222, 206, 174, 0.34)";
    ctx.lineWidth = Math.max(1.2, r * 0.22);
    ctx.stroke();

    // Cassini Division dark gap + brighter inner B-ring
    ctx.beginPath();
    ctx.ellipse(0, 0, r * 1.72, r * 0.5, 0, startA, endA);
    ctx.strokeStyle = frontHalf ? "rgba(244, 232, 206, 0.72)" : "rgba(244, 232, 206, 0.42)";
    ctx.lineWidth = Math.max(1.4, r * 0.28);
    ctx.stroke();

    // Subtle planet shadow falling onto the back half of rings on the anti-solar side
    if (!frontHalf) {
      ctx.beginPath();
      ctx.ellipse(-ux * r * 0.25, -uy * r * 0.25, r * 2.35, r * 0.7, 0, Math.PI * 1.15, Math.PI * 1.85);
      ctx.strokeStyle = "rgba(4, 5, 7, 0.55)";
      ctx.lineWidth = Math.max(2, r * 0.55);
      ctx.stroke();
    }

    ctx.restore();
  };

  const drawPlanet = (
    spec: PlanetSpec,
    x: number,
    y: number,
    depth: number,
    cx: number,
    cy: number,
    timeSec: number,
  ) => {
    const isNear = depth >= 0;
    const scale = isNear ? 1.0 + 0.16 * depth : 0.8 + 0.2 * ((depth + 1) * 0.5);
    const alpha = isNear ? 1 : 0.65 + 0.35 * ((depth + 1) * 0.5);
    const r = spec.planetR * scale;

    const dx = cx - x;
    const dy = cy - y;
    const dist = Math.hypot(dx, dy) || 1;
    const ux = dx / dist;
    const uy = dy / dist;

    ctx.save();
    ctx.globalAlpha = alpha;
    ctx.translate(x, y);

    if (spec.hasRing) {
      drawSaturnRings(r, ux, uy, false);
    }

    // Feathered outer atmospheric scattering aura (Earth, Venus, Jupiter, Saturn)
    if (spec.atmoColor) {
      const atmo = ctx.createRadialGradient(ux * r * 0.25, uy * r * 0.25, r * 0.7, 0, 0, r * 1.32);
      atmo.addColorStop(0, spec.atmoColor);
      atmo.addColorStop(1, "rgba(0,0,0,0)");
      ctx.beginPath();
      ctx.arc(0, 0, r * 1.32, 0, Math.PI * 2);
      ctx.fillStyle = atmo;
      ctx.fill();
    }

    // Procedural planetary texture sphere
    if (spec.sprite) {
      ctx.save();
      ctx.beginPath();
      ctx.arc(0, 0, r, 0, Math.PI * 2);
      ctx.clip();
      ctx.drawImage(spec.sprite, -r, -r, r * 2, r * 2);

      // Realistic directional spherical day/night terminator facing the Sun
      const terminator = ctx.createRadialGradient(
        ux * r * 0.68,
        uy * r * 0.68,
        r * 0.08,
        -ux * r * 0.35,
        -uy * r * 0.35,
        r * 1.55,
      );
      terminator.addColorStop(0, "rgba(255, 248, 228, 0.16)");
      terminator.addColorStop(0.45, "rgba(0, 0, 0, 0)");
      terminator.addColorStop(0.75, "rgba(4, 6, 10, 0.68)");
      terminator.addColorStop(1, "rgba(3, 4, 8, 0.92)");
      ctx.fillStyle = terminator;
      ctx.fillRect(-r, -r, r * 2, r * 2);
      ctx.restore();
    }

    if (spec.hasRing) {
      drawSaturnRings(r, ux, uy, true);
    }

    // Earth's shaded orbiting Moon
    if (spec.hasMoon) {
      const moonOrbitR = r * 2.15;
      const mTheta = timeSec * 2.5;
      const mp = projectOrbitPoint(moonOrbitR, mTheta, 0, 0);
      const mr = 1.45 * scale;
      ctx.beginPath();
      ctx.arc(mp.x, mp.y, mr, 0, Math.PI * 2);
      ctx.fillStyle = mp.depth >= 0 ? "#EAE4D6" : "#8B887E";
      ctx.fill();
    }

    ctx.restore();
  };

  const t0 = performance.now();
  const render = (now: number) => {
    if (stopped) return;
    const t = reducedMotion ? 0 : (now - t0) * 0.001;

    // Deep cosmic background with subtle dark galactic warmth
    ctx.fillStyle = COSMOS_BG;
    ctx.fillRect(0, 0, viewW, viewH);

    // 1. Background Twinkling Starfield
    for (const s of stars) {
      const alpha = s.baseAlpha * (0.45 + 0.55 * Math.sin(t * s.speed + s.phase));
      ctx.globalAlpha = alpha;
      ctx.fillStyle = s.color;
      ctx.beginPath();
      ctx.arc(s.nx * viewW, s.ny * viewH, s.radius, 0, Math.PI * 2);
      ctx.fill();

      if (s.bright) {
        ctx.globalAlpha = alpha * 0.35;
        ctx.fillRect(s.nx * viewW - s.radius * 2.6, s.ny * viewH - 0.35, s.radius * 5.2, 0.7);
        ctx.fillRect(s.nx * viewW - 0.35, s.ny * viewH - s.radius * 2.6, 0.7, s.radius * 5.2);
      }
    }
    ctx.globalAlpha = 1;

    // 2. Shared Enlarged Tilted Ecliptic Coordinate System
    const cx = viewW / 2;
    const cy = viewH * 0.44;
    const unit = Math.min(viewW * 0.51, viewH * 0.72);
    const bloomP =
      bloomStartedAt !== null ? Math.min(1, (now - bloomStartedAt) / 1100) : 0;

    // Subtle ecliptic plane guide
    ctx.save();
    ctx.translate(cx, cy);
    ctx.rotate(AXIS_ANGLE);
    ctx.beginPath();
    ctx.moveTo(-unit * 1.05, 0);
    ctx.lineTo(unit * 1.05, 0);
    ctx.strokeStyle = "rgba(244, 234, 213, 0.045)";
    ctx.lineWidth = 1;
    ctx.stroke();
    ctx.restore();

    const projected = planets.map((spec) => {
      const R = spec.rRatio * unit;
      const theta = spec.angle0 + t * spec.speed;
      const pos = projectOrbitPoint(R, theta, cx, cy);
      return { spec, R, theta, ...pos };
    });

    // 3. Back Halves of Orbital Ellipses + Far Motion Trails
    for (const item of projected) {
      drawOrbitHalf(cx, cy, item.R, Math.PI, Math.PI * 2, 0.065);
      drawMotionTrail(cx, cy, item.R, item.theta, false);
    }

    // 4. Far-Side Planets (depth < 0)
    const farPlanets = projected.filter((p) => p.depth < 0).sort((a, b) => a.depth - b.depth);
    for (const p of farPlanets) {
      drawPlanet(p.spec, p.x, p.y, p.depth, cx, cy, t);
    }

    // 5. Central Photorealistic Sun
    if (bloomP <= 0) {
      drawSun(cx, cy, unit, t, 0);
    }

    // 6. Front Halves of Orbital Ellipses + Near Motion Trails
    for (const item of projected) {
      drawOrbitHalf(cx, cy, item.R, 0, Math.PI, 0.115);
      drawMotionTrail(cx, cy, item.R, item.theta, true);
    }

    // 7. Near-Side Planets (depth >= 0)
    const nearPlanets = projected.filter((p) => p.depth >= 0).sort((a, b) => a.depth - b.depth);
    for (const p of nearPlanets) {
      drawPlanet(p.spec, p.x, p.y, p.depth, cx, cy, t);
    }

    // Slow Full-Screen Bright Yellow Sun Expansion During Exit
    if (bloomP > 0) {
      drawSun(cx, cy, unit, t, bloomP);
    }

    if (canvas.dataset.solarActive !== "1") {
      canvas.dataset.solarActive = "1";
    }

    if (!reducedMotion) {
      rafId = window.requestAnimationFrame(render);
    }
  };

  if (reducedMotion) {
    render(performance.now());
  } else {
    rafId = window.requestAnimationFrame(render);
  }

  return {
    setProgress: () => {},
    triggerSolarBloom() {
      if (bloomStartedAt === null) {
        bloomStartedAt = performance.now();
      }
    },
    unmount() {
      if (stopped) return;
      stopped = true;
      if (rafId) window.cancelAnimationFrame(rafId);
      if (ro) ro.disconnect();
      else globalThis.removeEventListener("resize", updateCanvasSize);
      canvas.remove();
    },
  };
}
