import { useEffect, useRef, useState } from "react";
import * as d3 from "d3";
import { feature } from "topojson-client";
import type { GeometryCollection, GeometryObject, Topology } from "topojson-specification";
import worldAtlas from "world-atlas/countries-110m.json";

interface GeoFeature {
  type: string;
  geometry: GeometryObject;
  properties: Record<string, unknown>;
}

interface WorldAtlasTopology extends Topology {
  objects: {
    countries: GeometryCollection;
  };
}

const COUNTRIES = feature(
  worldAtlas as unknown as WorldAtlasTopology,
  (worldAtlas as unknown as WorldAtlasTopology).objects.countries,
).features as GeoFeature[];

interface OrbitGlobeProps {
  strokeColor?: string;
  sphereOutlineColor?: string;
  autoRotateSpeed?: number;
}

export default function OrbitGlobe({
  strokeColor = "rgba(94, 234, 212, 0.42)",
  sphereOutlineColor = "rgba(244, 234, 213, 0.28)",
  autoRotateSpeed = 0.38,
}: OrbitGlobeProps) {
  const svgRef = useRef<SVGSVGElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const [rotation, setRotation] = useState<[number, number]>([-20, -18]);
  const [isDragging, setIsDragging] = useState(false);
  const [lastMouse, setLastMouse] = useState<[number, number]>([0, 0]);
  const [isVisible, setIsVisible] = useState(false);
  const [size, setSize] = useState(340);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;

    const updateSize = () => {
      if (el.offsetWidth > 0) setSize(el.offsetWidth);
    };
    updateSize();

    const ro = new ResizeObserver(updateSize);
    ro.observe(el);

    const io = new IntersectionObserver(
      ([entry]) => setIsVisible(entry.isIntersecting),
      { threshold: 0.05 },
    );
    io.observe(el);

    return () => {
      ro.disconnect();
      io.disconnect();
    };
  }, []);

  useEffect(() => {
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    const isMobile = window.matchMedia("(max-width: 767px)").matches;
    // Render crisp static globe on mobile viewports to avoid 60 FPS SVG thrashing (TBT -> ~0ms)
    if (reduced || isMobile || !isVisible || isDragging) return;

    let raf = 0;
    let cancelled = false;
    const startLoop = () => {
      if (cancelled) return;
      const step = () => {
        if (cancelled) return;
        setRotation((prev) => [(prev[0] + autoRotateSpeed) % 360, prev[1]]);
        raf = window.requestAnimationFrame(step);
      };
      raf = window.requestAnimationFrame(step);
    };

    const scheduleIdle = () => {
      if (typeof window.requestIdleCallback === "function") {
        window.requestIdleCallback(startLoop, { timeout: 600 });
      } else {
        window.setTimeout(startLoop, 250);
      }
    };

    if (document.readyState === "complete") {
      scheduleIdle();
    } else {
      window.addEventListener("load", scheduleIdle, { once: true });
    }

    return () => {
      cancelled = true;
      window.removeEventListener("load", scheduleIdle);
      window.cancelAnimationFrame(raf);
    };
  }, [autoRotateSpeed, isVisible, isDragging]);

  useEffect(() => {
    const svgEl = svgRef.current;
    if (!svgEl || !isVisible || size <= 0) return;

    const svg = d3.select(svgEl);
    svg.selectAll("*").remove();

    const projection = d3
      .geoOrthographic()
      .scale((size / 2) * 0.92)
      .translate([size / 2, size / 2])
      .rotate([rotation[0], rotation[1]])
      .precision(0.4);

    const path = d3.geoPath(projection);

    const graticule = d3.geoGraticule();
    const gratPath = path(graticule());
    if (gratPath) {
      svg
        .append("path")
        .attr("d", gratPath)
        .attr("fill", "none")
        .attr("stroke", "rgba(244, 234, 213, 0.08)")
        .attr("stroke-width", 0.7);
    }

    svg
      .selectAll(".orbit-country")
      .data(COUNTRIES)
      .enter()
      .append("path")
      .attr("d", (d) => path(d as unknown as d3.GeoPermissibleObjects) || "")
      .attr("fill", "rgba(16, 128, 84, 0.08)")
      .attr("stroke", strokeColor)
      .attr("stroke-width", 0.65);

    const spherePath = path({ type: "Sphere" });
    if (spherePath) {
      svg
        .append("path")
        .attr("d", spherePath)
        .attr("fill", "none")
        .attr("stroke", sphereOutlineColor)
        .attr("stroke-width", 1.25);
    }
  }, [rotation, size, isVisible, strokeColor, sphereOutlineColor]);

  return (
    <div
      ref={containerRef}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        aspectRatio: "1 / 1",
        maxWidth: "420px",
        maxHeight: "420px",
        minHeight: "280px",
      }}
    >
      <svg
        ref={svgRef}
        width={size}
        height={size}
        aria-hidden="true"
        onMouseDown={(e) => {
          setIsDragging(true);
          setLastMouse([e.clientX, e.clientY]);
        }}
        onMouseMove={(e) => {
          if (!isDragging) return;
          const dx = e.clientX - lastMouse[0];
          const dy = e.clientY - lastMouse[1];
          setRotation((prev) => [
            prev[0] + dx * 0.45,
            Math.max(-85, Math.min(85, prev[1] - dy * 0.45)),
          ]);
          setLastMouse([e.clientX, e.clientY]);
        }}
        onMouseUp={() => setIsDragging(false)}
        onMouseLeave={() => setIsDragging(false)}
        style={{
          display: "block",
          width: "100%",
          height: "100%",
          cursor: isDragging ? "grabbing" : "grab",
        }}
      />
    </div>
  );
}
