import { Moon, Sun } from "lucide-react";
import { useOrbitTheme } from "../lib/useTheme";

export interface ThemeToggleProps {
  className?: string;
}

export function ThemeToggle({ className = "" }: ThemeToggleProps) {
  const [theme, toggleTheme] = useOrbitTheme();
  const isLight = theme === "light";

  return (
    <button
      type="button"
      onClick={toggleTheme}
      role="switch"
      aria-checked={isLight}
      aria-label={isLight ? "Switch to dark mode" : "Switch to light mode"}
      title={isLight ? "Switch to dark mode" : "Switch to light mode"}
      data-theme-state={theme}
      className={`orbit-theme-toggle ${className}`.trim()}
    >
      <span className="orbit-theme-thumb" aria-hidden="true" />
      <span className={`orbit-theme-slot${isLight ? " is-active" : ""}`} aria-hidden="true">
        <Sun size={13} strokeWidth={1.9} />
      </span>
      <span className={`orbit-theme-slot${!isLight ? " is-active" : ""}`} aria-hidden="true">
        <Moon size={13} strokeWidth={1.9} />
      </span>
    </button>
  );
}
