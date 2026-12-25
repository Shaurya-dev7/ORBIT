import type { ReactNode } from "react";
import GlareHover from "./reactbits/GlareHover";

interface ReactBitsGlareProps {
  children?: ReactNode;
  glareColor?: string;
  glareOpacity?: number;
  background?: string;
  borderColor?: string;
  borderRadius?: string;
  className?: string;
}

export default function ReactBitsGlare({
  children,
  glareColor = "#8f4f0e",
  glareOpacity = 0.1,
  background = "#ffffff",
  borderColor = "rgba(14, 18, 27, 0.1)",
  borderRadius = "10px",
  className = "",
}: ReactBitsGlareProps) {
  return (
    <GlareHover
      width="100%"
      height="100%"
      background={background}
      borderColor={borderColor}
      borderRadius={borderRadius}
      glareColor={glareColor}
      glareOpacity={glareOpacity}
      variant="sheen"
      mode="hover"
      className={className}
    >
      {children}
    </GlareHover>
  );
}
