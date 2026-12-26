# ORBIT Cloud Feature Flags Registry & Cleanup Policy

Every runtime feature flag in ORBIT Cloud is defined in `cloud/worker/flags.ts` and governed by CI (`cloud/tests/featureFlags.test.ts`).

## Governance Rules

1. **Mandatory Metadata:** Every flag MUST specify `key`, `description`, `owner`, `createdAt`, `sunsetDate`, `cleanupPolicy`, `defaultValue`, `scope` (`public` | `tenant`), and `environments` (`local`, `staging`, `production`).
2. **Automatic CI Expiration Gate:** `validateFeatureFlagRegistry()` fails `npm --prefix cloud test` if any flag lacks an owner/cleanup policy or passes its `sunsetDate` without being removed or renewed.
3. **Permanent Kill Switches:** Only explicit operational kill switches (`maintenance_mode`, `signup_mode_open`) may use `sunsetDate: "permanent-ops-killswitch"`.

## Active Flags

| Key | Scope | Owner | Sunset Date | Cleanup Policy |
| :--- | :--- | :--- | :--- | :--- |
| `maintenance_mode` | `public` | `platform-sre` | `permanent-ops-killswitch` | Permanent operational kill switch; never auto-removed. |
| `signup_mode_open` | `public` | `growth-platform` | `permanent-ops-killswitch` | Permanent operational kill switch managed via Admin Ops. |
| `cloud_two_factor_ui` | `tenant` | `appsec-team` | `2027-06-30` | Remove flag after Neon Auth 2FA plugin is enabled across all production branches. |
| `cloud_toast_undo` | `tenant` | `uiux-team` | `2027-03-31` | Remove flag once undoable actions are verified across 2 stable releases. |
