import { useEffect, useState } from "react";

export type OrbitTheme = "dark" | "light";

const STORAGE_KEY = "orbit-theme";
export const THEME_CHANGE_EVENT = "orbit-theme-change";

export function readStoredTheme(): OrbitTheme {
  if (typeof window === "undefined") return "dark";
  try {
    const val = window.localStorage.getItem(STORAGE_KEY);
    return val === "light" ? "light" : "dark";
  } catch {
    return "dark";
  }
}

export function applyOrbitTheme(theme: OrbitTheme, broadcast = true): void {
  if (typeof document !== "undefined") {
    document.documentElement.dataset.theme = theme;
  }
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(STORAGE_KEY, theme);
    } catch {
      // Storage unavailable
    }
    if (broadcast) {
      window.dispatchEvent(new CustomEvent<OrbitTheme>(THEME_CHANGE_EVENT, { detail: theme }));
    }
  }
}

export function useOrbitTheme(): [OrbitTheme, () => void, (next: OrbitTheme) => void] {
  const [theme, setThemeState] = useState<OrbitTheme>(() => {
    if (typeof document !== "undefined" && document.documentElement.dataset.theme === "light") {
      return "light";
    }
    return readStoredTheme();
  });

  useEffect(() => {
    applyOrbitTheme(theme, false);
  }, [theme]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onThemeChange = (e: Event) => {
      const next = (e as CustomEvent<OrbitTheme>).detail;
      if (next === "light" || next === "dark") {
        setThemeState(next);
      }
    };
    const onStorage = (e: StorageEvent) => {
      if (e.key === STORAGE_KEY) {
        const next: OrbitTheme = e.newValue === "light" ? "light" : "dark";
        if (typeof document !== "undefined") {
          document.documentElement.dataset.theme = next;
        }
        setThemeState(next);
      }
    };
    window.addEventListener(THEME_CHANGE_EVENT, onThemeChange);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(THEME_CHANGE_EVENT, onThemeChange);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  const setTheme = (next: OrbitTheme) => {
    applyOrbitTheme(next, true);
    setThemeState(next);
  };

  const toggleTheme = () => {
    const next: OrbitTheme = theme === "dark" ? "light" : "dark";
    setTheme(next);
  };

  return [theme, toggleTheme, setTheme];
}
