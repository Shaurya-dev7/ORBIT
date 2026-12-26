import { useEffect, useState } from "react";

/**
 * Debounces rapid input changes (default 280ms) to reduce redundant client
 * filtering or API requests. Always pair with backend rate limiting.
 */
export function useDebouncedValue<T>(value: T, delayMs = 280): T {
  const [debounced, setDebounced] = useState<T>(value);

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebounced(value);
    }, Math.max(0, delayMs));
    return () => clearTimeout(timer);
  }, [value, delayMs]);

  return debounced;
}
