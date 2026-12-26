import { useEffect, useState } from "react";

export type FeatureFlagMap = Record<string, boolean>;

const DEFAULT_CLIENT_FLAGS: FeatureFlagMap = {
  maintenance_mode: false,
  signup_mode_open: true,
  cloud_two_factor_ui: true,
  cloud_toast_undo: true,
};

export function useFeatureFlags(isAuthenticated: boolean): FeatureFlagMap {
  const [flags, setFlags] = useState<FeatureFlagMap>(DEFAULT_CLIENT_FLAGS);

  useEffect(() => {
    let active = true;
    const url = isAuthenticated ? "/api/cloud/flags" : "/api/public/flags";
    fetch(url, { credentials: "include" })
      .then((r) => (r.ok ? r.json() : null))
      .then((data: { flags?: FeatureFlagMap } | null) => {
        if (active && data?.flags && typeof data.flags === "object") {
          setFlags((prev) => ({ ...prev, ...data.flags }));
        }
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [isAuthenticated]);

  return flags;
}
