import type { ReactNode } from "react";
import FadeContent from "./reactbits/FadeContent";

interface ReactBitsFadeProps {
  children?: ReactNode;
  duration?: number;
  delay?: number;
  className?: string;
}

export default function ReactBitsFade({
  children,
  duration = 0.55,
  delay = 0,
  className = "",
}: ReactBitsFadeProps) {
  return (
    <FadeContent
      effect="focus"
      blur={4}
      duration={duration}
      delay={delay}
      initialOpacity={0.92}
      trigger="scroll"
      once={true}
      className={className}
    >
      {children}
    </FadeContent>
  );
}
