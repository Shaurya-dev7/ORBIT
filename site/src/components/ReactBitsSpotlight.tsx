import type { ReactNode } from "react";
import SpotlightCard, { type SpotlightShape } from "./reactbits/SpotlightCard";

interface ReactBitsSpotlightProps {
  children?: ReactNode;
  theme?: "dark" | "light";
  spotlightColor?: string;
  intensity?: number;
  borderGlow?: number;
  shape?: SpotlightShape;
  className?: string;
}

export default function ReactBitsSpotlight({
  children,
  theme = "light",
  spotlightColor,
  intensity = 0.16,
  borderGlow = 0.45,
  shape = "circle",
  className = "",
}: ReactBitsSpotlightProps) {
  const color = spotlightColor ?? (theme === "dark" ? "#e5a95c" : "#8f4f0e");
  return (
    <SpotlightCard
      theme={theme}
      spotlightColor={color}
      intensity={intensity}
      borderGlow={borderGlow}
      shape={shape}
      className={className}
    >
      {children}
    </SpotlightCard>
  );
}
