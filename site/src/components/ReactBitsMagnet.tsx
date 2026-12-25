import type { ReactNode } from "react";
import Magnet from "./reactbits/Magnet";

interface ReactBitsMagnetProps {
  children: ReactNode;
  padding?: number;
  magnetStrength?: number;
  maxOffset?: number;
  className?: string;
}

export default function ReactBitsMagnet({
  children,
  padding = 56,
  magnetStrength = 3.2,
  maxOffset = 10,
  className = "",
}: ReactBitsMagnetProps) {
  return (
    <Magnet
      padding={padding}
      magnetStrength={magnetStrength}
      maxOffset={maxOffset}
      scale={1.015}
      className={className}
    >
      {children}
    </Magnet>
  );
}
