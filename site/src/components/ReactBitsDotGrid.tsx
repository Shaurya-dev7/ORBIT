import DotGrid from "./reactbits/DotGrid";

interface ReactBitsDotGridProps {
  baseColor?: string;
  activeColor?: string;
  dotSize?: number;
  gap?: number;
  opacity?: number;
  className?: string;
}

export default function ReactBitsDotGrid({
  baseColor = "#3c4454",
  activeColor = "#e5a95c",
  dotSize = 3,
  gap = 22,
  opacity = 0.55,
  className = "",
}: ReactBitsDotGridProps) {
  return (
    <div
      className={className}
      aria-hidden="true"
      style={{
        position: "absolute",
        inset: 0,
        pointerEvents: "none",
        zIndex: 0,
      }}
    >
      <DotGrid
        dotSize={dotSize}
        gap={gap}
        baseColor={baseColor}
        activeColor={activeColor}
        proximity={110}
        strength={18}
        glow={0.35}
        opacity={opacity}
        fade={0.35}
        clickShock={false}
      />
    </div>
  );
}
