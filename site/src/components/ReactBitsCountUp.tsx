import CountUp from "./reactbits/CountUp";

interface ReactBitsCountUpProps {
  to: number;
  from?: number;
  duration?: number;
  decimals?: number;
  prefix?: string;
  suffix?: string;
  separator?: string;
  mode?: "count" | "roll";
  className?: string;
}

export default function ReactBitsCountUp({
  to,
  from = 0,
  duration = 1.2,
  decimals = 0,
  prefix = "",
  suffix = "",
  separator = ",",
  mode = "roll",
  className = "",
}: ReactBitsCountUpProps) {
  return (
    <CountUp
      to={to}
      from={from}
      duration={duration}
      decimals={decimals}
      prefix={prefix}
      suffix={suffix}
      separator={separator}
      mode={mode}
      easing="expo"
      trigger="view"
      className={className}
    />
  );
}
