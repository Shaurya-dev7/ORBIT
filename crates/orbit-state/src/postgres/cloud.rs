use orbit_core::{
    decide_low_balance_alert, evaluate_credit_access, evaluate_credit_access_with_mode,
    evaluate_invite_acceptance, CoreError, CreditAccessOutcome, CreditLedgerKind,
    LowBalanceAlertKind, Role, TenantActivationStatus, TenantCreditAccount, TenantGuardrailPolicy,
    TenantId, TenantInviteRecord, TenantInviteStatus, TenantMemberRecord,
    DEFAULT_CREDIT_GRACE_HOURS, DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD,
    DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD, LOW_BALANCE_WARNING_THRESHOLD_NANO_USD,
};
use sqlx::Row;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{format_ts, parse_ts, parse_uuid_str, PostgresStore};
use crate::error::StateError;
use crate::store::{
    CreditDebitIdempotentResult, CreditDebitResult, CreditLedgerEntry, CreditTopupResult,
    LowBalanceAlertCandidate, StoredProviderKeyEncrypted, StoredProviderKeyMeta,
};

fn parse_ledger_kind(s: &str) -> Result<CreditLedgerKind, StateError> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(StateError::Serialization)
}

fn row_to_pg_credit_account(
    row: &sqlx::postgres::PgRow,
) -> Result<TenantCreditAccount, StateError> {
    let grace_str: Option<String> = row.try_get("soft_grace_started_at")?;
    Ok(TenantCreditAccount {
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        balance_nano_usd: row.try_get("balance_nano_usd")?,
        lifetime_credited_nano_usd: row.try_get("lifetime_credited_nano_usd")?,
        lifetime_debited_nano_usd: row.try_get("lifetime_debited_nano_usd")?,
        soft_grace_started_at: grace_str.as_deref().map(parse_ts).transpose()?,
        grace_hours: row.try_get::<i32, _>("grace_hours")?.max(0) as u32,
        low_balance_threshold_nano_usd: row.try_get("low_balance_threshold_nano_usd")?,
        max_inflight_overdraft_nano_usd: row
            .try_get::<i64, _>("max_inflight_overdraft_nano_usd")
            .unwrap_or(DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD),
        enforced: row.try_get("enforced")?,
        updated_at: parse_ts(&row.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_ledger_entry(row: &sqlx::postgres::PgRow) -> Result<CreditLedgerEntry, StateError> {
    Ok(CreditLedgerEntry {
        entry_id: parse_uuid_str(&row.try_get::<String, _>("entry_id")?)?,
        tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
        kind: parse_ledger_kind(&row.try_get::<String, _>("kind")?)?,
        amount_nano_usd: row.try_get("amount_nano_usd")?,
        balance_after_nano_usd: row.try_get("balance_after_nano_usd")?,
        external_ref: row.try_get("external_ref")?,
        description: row.try_get("description")?,
        created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
    })
}

impl PostgresStore {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn upsert_tenant_provider_key_impl(
        &self,
        tenant_id: &TenantId,
        provider: &str,
        key_hint: &str,
        nonce_b64: &str,
        ciphertext_b64: &str,
        key_version: i32,
        now: OffsetDateTime,
    ) -> Result<StoredProviderKeyMeta, StateError> {
        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO tenant_provider_keys (tenant_id, provider, key_hint, nonce_b64, ciphertext_b64, key_version, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(tenant_id, provider) DO UPDATE SET
                 key_hint = EXCLUDED.key_hint,
                 nonce_b64 = EXCLUDED.nonce_b64,
                 ciphertext_b64 = EXCLUDED.ciphertext_b64,
                 key_version = EXCLUDED.key_version,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(tenant_id.as_str())
        .bind(provider)
        .bind(key_hint)
        .bind(nonce_b64)
        .bind(ciphertext_b64)
        .bind(key_version)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;

        Ok(StoredProviderKeyMeta {
            tenant_id: tenant_id.clone(),
            provider: provider.to_string(),
            key_hint: key_hint.to_string(),
            key_version,
            updated_at: now,
        })
    }

    pub(super) async fn list_tenant_provider_keys_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<StoredProviderKeyMeta>, StateError> {
        let rows = sqlx::query(
            "SELECT tenant_id, provider, key_hint, key_version, updated_at
             FROM tenant_provider_keys
             WHERE tenant_id = $1
             ORDER BY provider ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|r| {
                Ok(StoredProviderKeyMeta {
                    tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
                    provider: r.try_get("provider")?,
                    key_hint: r.try_get("key_hint")?,
                    key_version: r.try_get("key_version")?,
                    updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
                })
            })
            .collect()
    }

    pub(super) async fn get_tenant_provider_key_encrypted_impl(
        &self,
        tenant_id: &TenantId,
        provider: &str,
    ) -> Result<Option<StoredProviderKeyEncrypted>, StateError> {
        let row = sqlx::query(
            "SELECT tenant_id, provider, key_hint, nonce_b64, ciphertext_b64, key_version, updated_at
             FROM tenant_provider_keys
             WHERE tenant_id = $1 AND provider = $2",
        )
        .bind(tenant_id.as_str())
        .bind(provider)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| {
            Ok(StoredProviderKeyEncrypted {
                tenant_id: TenantId::new(r.try_get::<String, _>("tenant_id")?)?,
                provider: r.try_get("provider")?,
                key_hint: r.try_get("key_hint")?,
                nonce_b64: r.try_get("nonce_b64")?,
                ciphertext_b64: r.try_get("ciphertext_b64")?,
                key_version: r.try_get("key_version")?,
                updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
            })
        })
        .transpose()
    }

    pub(super) async fn delete_tenant_provider_key_impl(
        &self,
        tenant_id: &TenantId,
        provider: &str,
    ) -> Result<bool, StateError> {
        let res =
            sqlx::query("DELETE FROM tenant_provider_keys WHERE tenant_id = $1 AND provider = $2")
                .bind(tenant_id.as_str())
                .bind(provider)
                .execute(&self.pool)
                .await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn get_or_create_credit_account_impl(
        &self,
        tenant_id: &TenantId,
        default_enforced: bool,
        now: OffsetDateTime,
    ) -> Result<TenantCreditAccount, StateError> {
        let now_str = format_ts(now)?;
        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                low_balance_threshold_nano_usd, grace_hours, soft_grace_started_at, enforced, updated_at
             ) VALUES ($1, 0, 0, 0, $2, $3, NULL, $4, $5)
             ON CONFLICT(tenant_id) DO NOTHING",
        )
        .bind(tenant_id.as_str())
        .bind(DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD)
        .bind(DEFAULT_CREDIT_GRACE_HOURS as i32)
        .bind(default_enforced)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;

        let row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_one(&self.pool)
            .await?;
        row_to_pg_credit_account(&row)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn credit_tenant_balance_idempotent_impl(
        &self,
        tenant_id: &TenantId,
        kind: CreditLedgerKind,
        amount_nano_usd: i64,
        external_ref: Option<&str>,
        description: &str,
        enforce_credits: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<CreditTopupResult, StateError> {
        let now_str = format_ts(now)?;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;

        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                low_balance_threshold_nano_usd, grace_hours, soft_grace_started_at, enforced, updated_at
             ) VALUES ($1, 0, 0, 0, $2, $3, NULL, $4, $5)
             ON CONFLICT(tenant_id) DO NOTHING",
        )
        .bind(tenant_id.as_str())
        .bind(DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD)
        .bind(DEFAULT_CREDIT_GRACE_HOURS as i32)
        .bind(enforce_credits.unwrap_or(false))
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        if let Some(ext_ref) = external_ref {
            if let Some(existing_row) = sqlx::query(
                "SELECT * FROM tenant_credit_ledger WHERE tenant_id = $1 AND external_ref = $2",
            )
            .bind(tenant_id.as_str())
            .bind(ext_ref)
            .fetch_optional(&mut *tx)
            .await?
            {
                let acc_row =
                    sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
                        .bind(tenant_id.as_str())
                        .fetch_one(&mut *tx)
                        .await?;
                let account = row_to_pg_credit_account(&acc_row)?;
                let entry = row_to_pg_ledger_entry(&existing_row)?;
                tx.commit().await?;
                return Ok(CreditTopupResult {
                    account,
                    entry,
                    idempotent_replay: true,
                });
            }
        }

        let acc_row =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        let current = row_to_pg_credit_account(&acc_row)?;
        if amount_nano_usd < 0 && current.balance_nano_usd.saturating_add(amount_nano_usd) < 0 {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: format!(
                    "INSUFFICIENT_BALANCE_FOR_DEDUCTION: cannot deduct {} NanoUsd from current balance {} NanoUsd",
                    amount_nano_usd.saturating_abs(),
                    current.balance_nano_usd
                ),
            }));
        }
        let new_balance = current.balance_nano_usd.saturating_add(amount_nano_usd);
        let new_credited = current
            .lifetime_credited_nano_usd
            .saturating_add(amount_nano_usd.max(0));
        let new_grace_str = if new_balance > 0 {
            None
        } else {
            current.soft_grace_started_at.map(format_ts).transpose()?
        };
        let new_enforced = enforce_credits.unwrap_or(current.enforced);

        sqlx::query(
            "UPDATE tenant_credit_accounts
             SET balance_nano_usd = $1,
                 lifetime_credited_nano_usd = $2,
                 soft_grace_started_at = $3,
                 enforced = $4,
                 updated_at = $5
             WHERE tenant_id = $6",
        )
        .bind(new_balance)
        .bind(new_credited)
        .bind(new_grace_str.as_deref())
        .bind(new_enforced)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        let entry_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd, external_ref, description, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(entry_id.to_string())
        .bind(tenant_id.as_str())
        .bind(kind.as_str())
        .bind(amount_nano_usd)
        .bind(new_balance)
        .bind(external_ref)
        .bind(description)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let updated_acc_row =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        let account = row_to_pg_credit_account(&updated_acc_row)?;
        tx.commit().await?;
        let _ = self
            .reset_tenant_alert_watermarks_on_credit_impl(tenant_id, new_balance, now)
            .await;

        Ok(CreditTopupResult {
            account,
            entry: CreditLedgerEntry {
                entry_id,
                tenant_id: tenant_id.clone(),
                kind,
                amount_nano_usd,
                balance_after_nano_usd: new_balance,
                external_ref: external_ref.map(str::to_string),
                description: description.to_string(),
                created_at: now,
            },
            idempotent_replay: false,
        })
    }

    pub(super) async fn debit_tenant_credits_atomic_impl(
        &self,
        tenant_id: &TenantId,
        amount_nano_usd: i64,
        description: &str,
        now: OffsetDateTime,
    ) -> Result<CreditDebitResult, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let acc_opt =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE")
                .bind(tenant_id.as_str())
                .fetch_optional(&mut *tx)
                .await?;

        let Some(acc_row) = acc_opt else {
            tx.commit().await?;
            return Ok(CreditDebitResult {
                account: TenantCreditAccount {
                    tenant_id: tenant_id.clone(),
                    balance_nano_usd: 0,
                    lifetime_credited_nano_usd: 0,
                    lifetime_debited_nano_usd: 0,
                    soft_grace_started_at: None,
                    grace_hours: DEFAULT_CREDIT_GRACE_HOURS,
                    low_balance_threshold_nano_usd: DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD,
                    max_inflight_overdraft_nano_usd: DEFAULT_MAX_INFLIGHT_OVERDRAFT_NANO_USD,
                    enforced: false,
                    updated_at: now,
                },
                outcome: CreditAccessOutcome::Allowed {
                    low_balance_warning: false,
                },
                entry: None,
            });
        };

        let account = row_to_pg_credit_account(&acc_row)?;
        let outcome = evaluate_credit_access(&account, amount_nano_usd, now)?;
        if !account.enforced {
            tx.commit().await?;
            return Ok(CreditDebitResult {
                account,
                outcome,
                entry: None,
            });
        }

        let now_str = format_ts(now)?;
        let new_balance = account.balance_nano_usd.saturating_sub(amount_nano_usd);
        let new_debited = account
            .lifetime_debited_nano_usd
            .saturating_add(amount_nano_usd.max(0));
        let new_grace_dt = match &outcome {
            CreditAccessOutcome::AllowedInGrace { .. } => {
                account.soft_grace_started_at.or(Some(now))
            }
            CreditAccessOutcome::Allowed { .. } => {
                if new_balance <= 0 {
                    account.soft_grace_started_at.or(Some(now))
                } else {
                    None
                }
            }
        };
        let new_grace_str = new_grace_dt.map(format_ts).transpose()?;

        sqlx::query(
            "UPDATE tenant_credit_accounts
             SET balance_nano_usd = $1,
                 lifetime_debited_nano_usd = $2,
                 soft_grace_started_at = $3,
                 updated_at = $4
             WHERE tenant_id = $5",
        )
        .bind(new_balance)
        .bind(new_debited)
        .bind(new_grace_str.as_deref())
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        let entry_id = Uuid::now_v7();
        let debit_amount = -amount_nano_usd.abs();
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd, external_ref, description, created_at
             ) VALUES ($1, $2, $3, $4, $5, NULL, $6, $7)",
        )
        .bind(entry_id.to_string())
        .bind(tenant_id.as_str())
        .bind(CreditLedgerKind::UsageDebit.as_str())
        .bind(debit_amount)
        .bind(new_balance)
        .bind(description)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let updated_row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
        let updated_acc = row_to_pg_credit_account(&updated_row)?;
        tx.commit().await?;

        Ok(CreditDebitResult {
            account: updated_acc,
            outcome,
            entry: Some(CreditLedgerEntry {
                entry_id,
                tenant_id: tenant_id.clone(),
                kind: CreditLedgerKind::UsageDebit,
                amount_nano_usd: debit_amount,
                balance_after_nano_usd: new_balance,
                external_ref: None,
                description: description.to_string(),
                created_at: now,
            }),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn debit_tenant_credits_idempotent_impl(
        &self,
        tenant_id: &TenantId,
        amount_nano_usd: i64,
        external_ref: &str,
        description: &str,
        is_inflight: bool,
        now: OffsetDateTime,
    ) -> Result<CreditDebitIdempotentResult, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let now_str = format_ts(now)?;

        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                low_balance_threshold_nano_usd, grace_hours, soft_grace_started_at, enforced, updated_at
             ) VALUES ($1, 0, 0, 0, $2, $3, NULL, FALSE, $4)
             ON CONFLICT(tenant_id) DO NOTHING",
        )
        .bind(tenant_id.as_str())
        .bind(DEFAULT_LOW_BALANCE_THRESHOLD_NANO_USD)
        .bind(DEFAULT_CREDIT_GRACE_HOURS as i32)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        if let Some(existing_row) = sqlx::query(
            "SELECT * FROM tenant_credit_ledger WHERE tenant_id = $1 AND external_ref = $2",
        )
        .bind(tenant_id.as_str())
        .bind(external_ref)
        .fetch_optional(&mut *tx)
        .await?
        {
            let acc_row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
            let account = row_to_pg_credit_account(&acc_row)?;
            let entry = row_to_pg_ledger_entry(&existing_row)?;
            tx.commit().await?;
            return Ok(CreditDebitIdempotentResult {
                account,
                entry: Some(entry),
                idempotent_replay: true,
            });
        }

        let acc_row =
            sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE")
                .bind(tenant_id.as_str())
                .fetch_one(&mut *tx)
                .await?;
        let account = row_to_pg_credit_account(&acc_row)?;
        let _outcome =
            evaluate_credit_access_with_mode(&account, amount_nano_usd, is_inflight, now)?;

        let new_balance = account.balance_nano_usd.saturating_sub(amount_nano_usd);
        let new_debited = account
            .lifetime_debited_nano_usd
            .saturating_add(amount_nano_usd.max(0));
        sqlx::query(
            "UPDATE tenant_credit_accounts
             SET balance_nano_usd = $1,
                 lifetime_debited_nano_usd = $2,
                 updated_at = $3
             WHERE tenant_id = $4",
        )
        .bind(new_balance)
        .bind(new_debited)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&mut *tx)
        .await?;

        let entry_id = Uuid::now_v7();
        let debit_amount = -amount_nano_usd.abs();
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd, external_ref, description, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(entry_id.to_string())
        .bind(tenant_id.as_str())
        .bind(CreditLedgerKind::UsageDebit.as_str())
        .bind(debit_amount)
        .bind(new_balance)
        .bind(external_ref)
        .bind(description)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let updated_row = sqlx::query("SELECT * FROM tenant_credit_accounts WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
        let updated_acc = row_to_pg_credit_account(&updated_row)?;
        tx.commit().await?;

        Ok(CreditDebitIdempotentResult {
            account: updated_acc,
            entry: Some(CreditLedgerEntry {
                entry_id,
                tenant_id: tenant_id.clone(),
                kind: CreditLedgerKind::UsageDebit,
                amount_nano_usd: debit_amount,
                balance_after_nano_usd: new_balance,
                external_ref: Some(external_ref.to_string()),
                description: description.to_string(),
                created_at: now,
            }),
            idempotent_replay: false,
        })
    }

    pub(super) async fn list_credit_ledger_impl(
        &self,
        tenant_id: &TenantId,
        limit: usize,
    ) -> Result<Vec<CreditLedgerEntry>, StateError> {
        let rows = sqlx::query(
            "SELECT * FROM tenant_credit_ledger WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT $2",
        )
        .bind(tenant_id.as_str())
        .bind(limit.clamp(1, 200) as i64)
        .fetch_all(&self.pool)
        .await?;

        rows.iter().map(row_to_pg_ledger_entry).collect()
    }

    pub(super) async fn upsert_tenant_guardrails_impl(
        &self,
        policy: &TenantGuardrailPolicy,
    ) -> Result<TenantGuardrailPolicy, StateError> {
        let json_str = serde_json::to_string(policy)?;
        let now_str = format_ts(policy.updated_at)?;
        sqlx::query(
            "INSERT INTO tenant_guardrails (tenant_id, policy_json, updated_at)
             VALUES ($1, $2, $3)
             ON CONFLICT(tenant_id) DO UPDATE SET
                 policy_json = EXCLUDED.policy_json,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(policy.tenant_id.as_str())
        .bind(&json_str)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(policy.clone())
    }

    pub(super) async fn get_tenant_guardrails_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Option<TenantGuardrailPolicy>, StateError> {
        let row = sqlx::query("SELECT policy_json FROM tenant_guardrails WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            let s: String = r.try_get("policy_json")?;
            serde_json::from_str(&s).map_err(StateError::Serialization)
        })
        .transpose()
    }

    pub(super) async fn get_tenant_profile_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Option<orbit_core::TenantProfile>, StateError> {
        let row = sqlx::query("SELECT profile_json FROM tenant_profiles WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            let s: String = r.try_get("profile_json")?;
            serde_json::from_str(&s).map_err(StateError::Serialization)
        })
        .transpose()
    }

    pub(super) async fn upsert_tenant_profile_impl(
        &self,
        profile: &orbit_core::TenantProfile,
    ) -> Result<orbit_core::TenantProfile, StateError> {
        profile.validate().map_err(StateError::Core)?;
        let json_str = serde_json::to_string(profile)?;
        let now_str = format_ts(profile.updated_at)?;
        sqlx::query(
            "INSERT INTO tenant_profiles (
                 tenant_id, account_type, workspace_name, organization_name,
                 onboarding_completed, profile_json, updated_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(tenant_id) DO UPDATE SET
                 account_type = EXCLUDED.account_type,
                 workspace_name = EXCLUDED.workspace_name,
                 organization_name = EXCLUDED.organization_name,
                 onboarding_completed = EXCLUDED.onboarding_completed,
                 profile_json = EXCLUDED.profile_json,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(profile.tenant_id.as_str())
        .bind(profile.account_type.as_str())
        .bind(profile.workspace_name.trim())
        .bind(profile.organization_name.as_deref().map(str::trim))
        .bind(profile.onboarding_completed)
        .bind(&json_str)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;
        Ok(profile.clone())
    }

    pub(super) async fn delete_all_tenant_provider_keys_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<u64, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res = sqlx::query("DELETE FROM tenant_provider_keys WHERE tenant_id = $1")
            .bind(tenant_id.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn revoke_all_api_keys_for_tenant_impl(
        &self,
        tenant_id: &TenantId,
        now: OffsetDateTime,
    ) -> Result<u64, StateError> {
        let now_str = format_ts(now)?;
        let res = sqlx::query(
            "UPDATE api_keys SET revoked_at = $1 WHERE tenant_id = $2 AND revoked_at IS NULL",
        )
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub(super) async fn reset_tenant_alert_watermarks_on_credit_impl(
        &self,
        tenant_id: &TenantId,
        new_balance_nano_usd: i64,
        now: OffsetDateTime,
    ) -> Result<(), StateError> {
        let now_str = format_ts(now)?;
        let reset_zero = new_balance_nano_usd > 0;
        let reset_low = new_balance_nano_usd > LOW_BALANCE_WARNING_THRESHOLD_NANO_USD;
        if !reset_zero {
            return Ok(());
        }
        sqlx::query(
            "UPDATE tenant_alert_watermarks
             SET warned_zero_balance = FALSE,
                 warned_low_balance = CASE WHEN $1 THEN FALSE ELSE warned_low_balance END,
                 updated_at = $2
             WHERE tenant_id = $3",
        )
        .bind(reset_low)
        .bind(&now_str)
        .bind(tenant_id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(super) async fn claim_due_low_balance_alerts_impl(
        &self,
        threshold_nano_usd: i64,
        limit: u32,
        now: OffsetDateTime,
    ) -> Result<Vec<LowBalanceAlertCandidate>, StateError> {
        let mut tx = self.pool.begin().await?;
        let now_str = format_ts(now)?;
        let cap = i64::from(limit.clamp(1, 200));

        let rows = sqlx::query(
            "SELECT
                c.tenant_id,
                c.balance_nano_usd,
                c.enforced,
                COALESCE(w.warned_low_balance, FALSE) AS warned_low,
                COALESCE(w.warned_zero_balance, FALSE) AS warned_zero,
                tp.workspace_name,
                tp.profile_json
             FROM tenant_credit_accounts c
             JOIN tenants t ON t.tenant_id = c.tenant_id
             LEFT JOIN tenant_alert_watermarks w ON w.tenant_id = c.tenant_id
             LEFT JOIN tenant_profiles tp ON tp.tenant_id = c.tenant_id
             WHERE t.status = 'active'
               AND c.enforced = TRUE
               AND c.balance_nano_usd <= $1
             ORDER BY c.balance_nano_usd ASC
             LIMIT $2
             FOR UPDATE OF c SKIP LOCKED",
        )
        .bind(threshold_nano_usd)
        .bind(cap)
        .fetch_all(&mut *tx)
        .await?;

        let mut claimed = Vec::new();
        for row in rows {
            let tid_raw: String = row.try_get("tenant_id")?;
            let balance: i64 = row.try_get("balance_nano_usd")?;
            let enforced: bool = row.try_get("enforced")?;
            let warned_low: bool = row.try_get("warned_low")?;
            let warned_zero: bool = row.try_get("warned_zero")?;

            let Some(kind) = decide_low_balance_alert(
                balance,
                enforced,
                warned_low,
                warned_zero,
                threshold_nano_usd,
            ) else {
                continue;
            };

            let next_low = warned_low
                || matches!(
                    kind,
                    LowBalanceAlertKind::LowBalanceWarning | LowBalanceAlertKind::BalanceExhausted
                );
            let next_zero = warned_zero || matches!(kind, LowBalanceAlertKind::BalanceExhausted);

            sqlx::query(
                "INSERT INTO tenant_alert_watermarks (
                    tenant_id, warned_low_balance, warned_zero_balance, last_alert_kind, last_alerted_at, updated_at
                 ) VALUES ($1, $2, $3, $4, $5, $5)
                 ON CONFLICT(tenant_id) DO UPDATE SET
                    warned_low_balance = EXCLUDED.warned_low_balance,
                    warned_zero_balance = EXCLUDED.warned_zero_balance,
                    last_alert_kind = EXCLUDED.last_alert_kind,
                    last_alerted_at = EXCLUDED.last_alerted_at,
                    updated_at = EXCLUDED.updated_at",
            )
            .bind(&tid_raw)
            .bind(next_low)
            .bind(next_zero)
            .bind(kind.as_str())
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;

            let workspace_name: Option<String> = row.try_get("workspace_name")?;
            let profile_json: Option<String> = row.try_get("profile_json")?;
            let parsed_prof = profile_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<orbit_core::TenantProfile>(s).ok());
            let recipient_email = parsed_prof.as_ref().and_then(|p| {
                p.billing
                    .billing_email
                    .clone()
                    .or_else(|| p.consent.as_ref().and_then(|c| c.actor_email.clone()))
            });

            claimed.push(LowBalanceAlertCandidate {
                tenant_id: TenantId::new(tid_raw)?,
                alert_kind: kind,
                balance_nano_usd: balance,
                threshold_nano_usd,
                workspace_name,
                recipient_email,
            });
        }

        tx.commit().await?;
        Ok(claimed)
    }

    pub(super) async fn upsert_tenant_member_impl(
        &self,
        member: &TenantMemberRecord,
    ) -> Result<TenantMemberRecord, StateError> {
        let mut tx = self.begin_tenant_tx(member.tenant_id.as_str()).await?;
        let email = member.email.trim().to_ascii_lowercase();
        let role_str = format!("{:?}", member.role).to_ascii_lowercase();
        let joined = format_ts(member.joined_at)?;
        sqlx::query(
            "INSERT INTO tenant_members (
                member_id, tenant_id, email, role, status, invited_by_email, joined_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(tenant_id, email) DO UPDATE SET
                role = EXCLUDED.role,
                status = EXCLUDED.status,
                invited_by_email = COALESCE(EXCLUDED.invited_by_email, tenant_members.invited_by_email)",
        )
        .bind(&member.member_id)
        .bind(member.tenant_id.as_str())
        .bind(&email)
        .bind(&role_str)
        .bind(&member.status)
        .bind(&member.invited_by_email)
        .bind(&joined)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(member.clone())
    }

    pub(super) async fn list_tenant_members_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<TenantMemberRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE tenant_id = $1 AND status = 'active'
             ORDER BY joined_at ASC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(TenantMemberRecord {
                member_id: row.try_get("member_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
                status: row.try_get("status")?,
                invited_by_email: row.try_get("invited_by_email")?,
                joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn remove_tenant_member_impl(
        &self,
        tenant_id: &TenantId,
        member_id: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let target = sqlx::query(
            "SELECT role, status FROM tenant_members WHERE tenant_id = $1 AND member_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = target else {
            return Ok(false);
        };
        let role_str: String = row.try_get("role")?;
        let status_str: String = row.try_get("status")?;
        if role_str == "admin" && status_str == "active" {
            let cnt: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM tenant_members
                 WHERE tenant_id = $1 AND role = 'admin' AND status = 'active'",
            )
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
            if cnt <= 1 {
                return Err(StateError::Core(CoreError::InvalidInput {
                    reason: "LAST_ADMIN_PROTECTED".to_string(),
                }));
            }
        }
        let res = sqlx::query(
            "UPDATE tenant_members SET status = 'removed' WHERE tenant_id = $1 AND member_id = $2",
        )
        .bind(tenant_id.as_str())
        .bind(member_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn list_memberships_for_email_impl(
        &self,
        email: &str,
    ) -> Result<Vec<TenantMemberRecord>, StateError> {
        let norm = email.trim().to_ascii_lowercase();
        let rows = sqlx::query(
            "SELECT member_id, tenant_id, email, role, status, invited_by_email, joined_at
             FROM tenant_members
             WHERE LOWER(email) = $1 AND status = 'active'
             ORDER BY joined_at ASC",
        )
        .bind(&norm)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(TenantMemberRecord {
                member_id: row.try_get("member_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
                status: row.try_get("status")?,
                invited_by_email: row.try_get("invited_by_email")?,
                joined_at: parse_ts(&row.try_get::<String, _>("joined_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn create_tenant_invite_impl(
        &self,
        invite: &TenantInviteRecord,
    ) -> Result<TenantInviteRecord, StateError> {
        let mut tx = self.begin_tenant_tx(invite.tenant_id.as_str()).await?;
        let role_str = format!("{:?}", invite.role).to_ascii_lowercase();
        let expires_at = format_ts(invite.expires_at)?;
        let accepted_at = invite.accepted_at.map(format_ts).transpose()?;
        let created_at = format_ts(invite.created_at)?;
        sqlx::query(
            "INSERT INTO tenant_invites (
                invite_id, tenant_id, email, role, token_sha256, status,
                invited_by_email, expires_at, accepted_at, created_at
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(&invite.invite_id)
        .bind(invite.tenant_id.as_str())
        .bind(invite.email.trim().to_ascii_lowercase())
        .bind(&role_str)
        .bind(&invite.token_sha256)
        .bind(invite.status.as_str())
        .bind(&invite.invited_by_email)
        .bind(&expires_at)
        .bind(accepted_at.as_deref())
        .bind(&created_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(invite.clone())
    }

    pub(super) async fn list_tenant_invites_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<Vec<TenantInviteRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            "SELECT invite_id, tenant_id, email, role, token_sha256, status,
                    invited_by_email, expires_at, accepted_at, created_at
             FROM tenant_invites
             WHERE tenant_id = $1
             ORDER BY created_at DESC",
        )
        .bind(tenant_id.as_str())
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let acc_raw: Option<String> = row.try_get("accepted_at")?;
            out.push(TenantInviteRecord {
                invite_id: row.try_get("invite_id")?,
                tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
                email: row.try_get("email")?,
                role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
                token_sha256: row.try_get("token_sha256")?,
                status: TenantInviteStatus::parse(&row.try_get::<String, _>("status")?)?,
                invited_by_email: row.try_get("invited_by_email")?,
                expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
                accepted_at: acc_raw.as_deref().map(parse_ts).transpose()?,
                created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
            });
        }
        Ok(out)
    }

    pub(super) async fn revoke_tenant_invite_impl(
        &self,
        tenant_id: &TenantId,
        invite_id: &str,
    ) -> Result<bool, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let res = sqlx::query(
            "UPDATE tenant_invites SET status = 'revoked'
             WHERE tenant_id = $1 AND invite_id = $2 AND status = 'pending'",
        )
        .bind(tenant_id.as_str())
        .bind(invite_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn accept_tenant_invite_by_token_hash_impl(
        &self,
        token_sha256: &str,
        accepting_email: &str,
        now: OffsetDateTime,
    ) -> Result<TenantMemberRecord, StateError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT invite_id, tenant_id, email, role, token_sha256, status,
                    invited_by_email, expires_at, accepted_at, created_at
             FROM tenant_invites
             WHERE token_sha256 = $1
             FOR UPDATE",
        )
        .bind(token_sha256)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StateError::NotFound("invite token not found".to_string()))?;

        let acc_raw: Option<String> = row.try_get("accepted_at")?;
        let invite = TenantInviteRecord {
            invite_id: row.try_get("invite_id")?,
            tenant_id: TenantId::new(row.try_get::<String, _>("tenant_id")?)?,
            email: row.try_get("email")?,
            role: parse_pg_role_str(&row.try_get::<String, _>("role")?)?,
            token_sha256: row.try_get("token_sha256")?,
            status: TenantInviteStatus::parse(&row.try_get::<String, _>("status")?)?,
            invited_by_email: row.try_get("invited_by_email")?,
            expires_at: parse_ts(&row.try_get::<String, _>("expires_at")?)?,
            accepted_at: acc_raw.as_deref().map(parse_ts).transpose()?,
            created_at: parse_ts(&row.try_get::<String, _>("created_at")?)?,
        };
        evaluate_invite_acceptance(&invite, accepting_email, now).map_err(StateError::Core)?;

        let now_str = format_ts(now)?;
        sqlx::query(
            "UPDATE tenant_invites SET status = 'accepted', accepted_at = $1 WHERE invite_id = $2",
        )
        .bind(&now_str)
        .bind(&invite.invite_id)
        .execute(&mut *tx)
        .await?;

        let member = TenantMemberRecord {
            member_id: Uuid::now_v7().to_string(),
            tenant_id: invite.tenant_id.clone(),
            email: accepting_email.trim().to_ascii_lowercase(),
            role: invite.role,
            status: "active".to_string(),
            invited_by_email: Some(invite.invited_by_email.clone()),
            joined_at: now,
        };
        let role_str = format!("{:?}", member.role).to_ascii_lowercase();
        sqlx::query(
            "INSERT INTO tenant_members (
                member_id, tenant_id, email, role, status, invited_by_email, joined_at
             ) VALUES ($1, $2, $3, $4, 'active', $5, $6)
             ON CONFLICT(tenant_id, email) DO UPDATE SET
                role = EXCLUDED.role,
                status = 'active'",
        )
        .bind(&member.member_id)
        .bind(member.tenant_id.as_str())
        .bind(&member.email)
        .bind(&role_str)
        .bind(&member.invited_by_email)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(member)
    }

    pub(super) async fn get_tenant_activation_status_impl(
        &self,
        tenant_id: &TenantId,
    ) -> Result<TenantActivationStatus, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let tid = tenant_id.as_str();
        let onboarding_completed: bool = sqlx::query_scalar(
            "SELECT COALESCE(BOOL_OR(onboarding_completed), FALSE) FROM tenant_profiles WHERE tenant_id = $1",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;

        let byok_configured: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM tenant_provider_keys WHERE tenant_id = $1",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;

        let guardrails_configured: bool =
            sqlx::query_scalar("SELECT COUNT(*) > 0 FROM tenant_guardrails WHERE tenant_id = $1")
                .bind(tid)
                .fetch_one(&mut *tx)
                .await?;

        let api_key_minted: bool = sqlx::query_scalar(
            "SELECT COUNT(*) > 0 FROM api_keys WHERE tenant_id = $1 AND revoked_at IS NULL",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;

        let first_task_at: Option<String> =
            sqlx::query_scalar("SELECT MIN(created_at) FROM tasks WHERE tenant_id = $1")
                .bind(tid)
                .fetch_one(&mut *tx)
                .await?;
        let first_debit_at: Option<String> = sqlx::query_scalar(
            "SELECT MIN(created_at) FROM tenant_credit_ledger WHERE tenant_id = $1 AND amount_nano_usd < 0",
        )
        .bind(tid)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        let first_req_str = match (first_task_at, first_debit_at) {
            (Some(a), Some(b)) => Some(if a <= b { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let first_request_at = first_req_str.as_deref().map(parse_ts).transpose()?;

        Ok(TenantActivationStatus::from_flags(
            onboarding_completed,
            byok_configured,
            guardrails_configured,
            api_key_minted,
            first_request_at,
        ))
    }
}

fn parse_pg_role_str(raw: &str) -> Result<Role, StateError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" => Ok(Role::Admin),
        "operator" => Ok(Role::Operator),
        "developer" => Ok(Role::Developer),
        "viewer" => Ok(Role::Viewer),
        "worker" => Ok(Role::Worker),
        other => Err(StateError::Core(CoreError::InvalidInput {
            reason: format!("invalid role '{other}'"),
        })),
    }
}
