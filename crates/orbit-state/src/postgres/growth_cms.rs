//! PostgreSQL 17 implementation of God-Mode v2 Part 1B (Coupons, Live CMS, Media,
//! Status Incidents, Changelog, and Server-Authoritative Credit Packs).
//! All cross-tenant/admin/public queries run inside `begin_system_tx()` (zero bare `&self.pool`).

use orbit_core::{
    ChangelogEntryRecord, CoreError, CouponRecord, CouponRedemptionRecord, CreditPackRecord,
    SiteCmsRevisionRecord, SiteMediaAssetRecord, StatusIncidentRecord, TenantId,
};
use sqlx::{postgres::PgRow, Row};
use time::{Duration as TimeDuration, OffsetDateTime};
use uuid::Uuid;

use super::{format_ts, parse_ts, PostgresStore};
use crate::error::StateError;

fn row_to_pg_coupon(r: &PgRow) -> Result<CouponRecord, StateError> {
    let allowed_raw: String = r.try_get("allowed_tenant_ids_json")?;
    let starts_at: Option<String> = r.try_get("starts_at")?;
    let expires_at: Option<String> = r.try_get("expires_at")?;
    Ok(CouponRecord {
        coupon_id: r.try_get("coupon_id")?,
        code: r.try_get("code")?,
        description: r.try_get("description")?,
        kind: r.try_get("kind")?,
        credit_amount_nano_usd: r.try_get("credit_amount_nano_usd")?,
        bonus_bps: r.try_get("bonus_bps")?,
        discount_bps: r.try_get("discount_bps")?,
        min_topup_nano_usd: r.try_get("min_topup_nano_usd")?,
        max_redemptions: r.try_get("max_redemptions")?,
        redeemed_count: r.try_get("redeemed_count")?,
        per_tenant_limit: r.try_get("per_tenant_limit")?,
        first_time_only: r.try_get("first_time_only")?,
        allowed_tenant_ids: serde_json::from_str(&allowed_raw).unwrap_or_default(),
        starts_at: starts_at.as_deref().map(parse_ts).transpose()?,
        expires_at: expires_at.as_deref().map(parse_ts).transpose()?,
        active: r.try_get("active")?,
        created_by: r.try_get("created_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_redemption(r: &PgRow) -> Result<CouponRedemptionRecord, StateError> {
    Ok(CouponRedemptionRecord {
        redemption_id: r.try_get("redemption_id")?,
        coupon_id: r.try_get("coupon_id")?,
        code: r.try_get("code")?,
        tenant_id: r.try_get("tenant_id")?,
        kind: r.try_get("kind")?,
        credited_nano_usd: r.try_get("credited_nano_usd")?,
        applied_to_order_id: r.try_get("applied_to_order_id")?,
        ledger_entry_id: r.try_get("ledger_entry_id")?,
        redeemed_by: r.try_get("redeemed_by")?,
        redeemed_at: parse_ts(&r.try_get::<String, _>("redeemed_at")?)?,
    })
}

fn row_to_pg_cms(r: &PgRow) -> Result<SiteCmsRevisionRecord, StateError> {
    let raw: String = r.try_get("content_json")?;
    let pub_at: Option<String> = r.try_get("published_at")?;
    Ok(SiteCmsRevisionRecord {
        revision_id: r.try_get("revision_id")?,
        version_seq: r.try_get("version_seq")?,
        status: r.try_get("status")?,
        content_json: serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({})),
        change_note: r.try_get("change_note")?,
        created_by: r.try_get("created_by")?,
        published_by: r.try_get("published_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        published_at: pub_at.as_deref().map(parse_ts).transpose()?,
    })
}

fn row_to_pg_media(r: &PgRow) -> Result<SiteMediaAssetRecord, StateError> {
    Ok(SiteMediaAssetRecord {
        media_id: r.try_get("media_id")?,
        slot_key: r.try_get("slot_key")?,
        alt_text: r.try_get("alt_text")?,
        content_type: r.try_get("content_type")?,
        byte_size: r.try_get("byte_size")?,
        sha256: r.try_get("sha256")?,
        storage_key: r.try_get("storage_key")?,
        uploaded_by: r.try_get("uploaded_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
    })
}

fn row_to_pg_incident(r: &PgRow) -> Result<StatusIncidentRecord, StateError> {
    let comp_raw: String = r.try_get("affected_components_json")?;
    let upd_raw: String = r.try_get("updates_json")?;
    let ss: Option<String> = r.try_get("scheduled_start_at")?;
    let se: Option<String> = r.try_get("scheduled_end_at")?;
    let res: Option<String> = r.try_get("resolved_at")?;
    Ok(StatusIncidentRecord {
        incident_id: r.try_get("incident_id")?,
        title: r.try_get("title")?,
        message: r.try_get("message")?,
        severity: r.try_get("severity")?,
        status: r.try_get("status")?,
        is_maintenance: r.try_get("is_maintenance")?,
        affected_components: serde_json::from_str(&comp_raw).unwrap_or_default(),
        updates: serde_json::from_str(&upd_raw).unwrap_or_default(),
        scheduled_start_at: ss.as_deref().map(parse_ts).transpose()?,
        scheduled_end_at: se.as_deref().map(parse_ts).transpose()?,
        resolved_at: res.as_deref().map(parse_ts).transpose()?,
        created_by: r.try_get("created_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_changelog(r: &PgRow) -> Result<ChangelogEntryRecord, StateError> {
    let pub_at: Option<String> = r.try_get("published_at")?;
    Ok(ChangelogEntryRecord {
        entry_id: r.try_get("entry_id")?,
        slug: r.try_get("slug")?,
        version_tag: r.try_get("version_tag")?,
        title: r.try_get("title")?,
        category: r.try_get("category")?,
        summary_md: r.try_get("summary_md")?,
        published: r.try_get("published")?,
        published_at: pub_at.as_deref().map(parse_ts).transpose()?,
        created_by: r.try_get("created_by")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

fn row_to_pg_pack(r: &PgRow) -> Result<CreditPackRecord, StateError> {
    Ok(CreditPackRecord {
        pack_id: r.try_get("pack_id")?,
        currency: r.try_get("currency")?,
        label: r.try_get("label")?,
        amount_minor: r.try_get("amount_minor")?,
        credit_value_nano_usd: r.try_get("credit_value_nano_usd")?,
        bonus_bps: r.try_get("bonus_bps")?,
        badge_text: r.try_get("badge_text")?,
        sort_order: r.try_get("sort_order")?,
        active: r.try_get("active")?,
        updated_by: r.try_get("updated_by")?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

impl PostgresStore {
    pub(super) async fn list_coupons_impl(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<CouponRecord>, u64), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM coupons")
            .fetch_one(&mut *tx)
            .await?;
        let rows = sqlx::query("SELECT * FROM coupons ORDER BY created_at DESC LIMIT $1 OFFSET $2")
            .bind(limit.clamp(1, 200) as i64)
            .bind(offset as i64)
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        let items = rows
            .iter()
            .map(row_to_pg_coupon)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((items, total.max(0) as u64))
    }

    pub(super) async fn get_coupon_by_code_impl(
        &self,
        code: &str,
    ) -> Result<Option<CouponRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM coupons WHERE code = $1")
            .bind(code)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_coupon).transpose()
    }

    pub(super) async fn create_coupon_impl(
        &self,
        c: &CouponRecord,
    ) -> Result<CouponRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO coupons (
                coupon_id, code, description, kind, credit_amount_nano_usd, bonus_bps,
                discount_bps, min_topup_nano_usd, max_redemptions, redeemed_count,
                per_tenant_limit, first_time_only, allowed_tenant_ids_json, starts_at,
                expires_at, active, created_by, created_at, updated_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,0,$10,$11,$12,$13,$14,$15,$16,$17,$18)",
        )
        .bind(&c.coupon_id)
        .bind(&c.code)
        .bind(&c.description)
        .bind(&c.kind)
        .bind(c.credit_amount_nano_usd)
        .bind(c.bonus_bps)
        .bind(c.discount_bps)
        .bind(c.min_topup_nano_usd)
        .bind(c.max_redemptions)
        .bind(c.per_tenant_limit)
        .bind(c.first_time_only)
        .bind(serde_json::to_string(&c.allowed_tenant_ids)?)
        .bind(c.starts_at.map(format_ts).transpose()?)
        .bind(c.expires_at.map(format_ts).transpose()?)
        .bind(c.active)
        .bind(&c.created_by)
        .bind(format_ts(c.created_at)?)
        .bind(format_ts(c.updated_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(c.clone())
    }

    pub(super) async fn update_coupon_impl(
        &self,
        coupon_id: &str,
        description: Option<&str>,
        active: Option<bool>,
        max_redemptions: Option<i64>,
        expires_at: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Result<Option<CouponRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM coupons WHERE coupon_id = $1 FOR UPDATE")
            .bind(coupon_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let mut c = row_to_pg_coupon(&row)?;
        if let Some(d) = description {
            c.description = d.to_string();
        }
        if let Some(a) = active {
            c.active = a;
        }
        if let Some(m) = max_redemptions {
            c.max_redemptions = Some(m);
        }
        if expires_at.is_some() {
            c.expires_at = expires_at;
        }
        c.updated_at = now;
        sqlx::query(
            "UPDATE coupons SET description = $1, active = $2, max_redemptions = $3, expires_at = $4, updated_at = $5 WHERE coupon_id = $6",
        )
        .bind(&c.description)
        .bind(c.active)
        .bind(c.max_redemptions)
        .bind(c.expires_at.map(format_ts).transpose()?)
        .bind(format_ts(c.updated_at)?)
        .bind(coupon_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(c))
    }

    pub(super) async fn delete_coupon_impl(
        &self,
        coupon_id: &str,
    ) -> Result<Option<CouponRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM coupons WHERE coupon_id = $1 FOR UPDATE")
            .bind(coupon_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let c = row_to_pg_coupon(&row)?;
        sqlx::query("DELETE FROM coupons WHERE coupon_id = $1")
            .bind(coupon_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(c))
    }

    pub(super) async fn list_coupon_redemptions_impl(
        &self,
        coupon_id: Option<&str>,
        tenant_id: Option<&str>,
    ) -> Result<Vec<CouponRedemptionRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            "SELECT * FROM coupon_redemptions
             WHERE ($1::TEXT IS NULL OR coupon_id = $1)
               AND ($2::TEXT IS NULL OR tenant_id = $2)
             ORDER BY redeemed_at DESC LIMIT 200",
        )
        .bind(coupon_id)
        .bind(tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_redemption).collect()
    }

    pub(super) async fn count_tenant_coupon_redemptions_impl(
        &self,
        coupon_id: &str,
        tenant_id: &str,
    ) -> Result<i64, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id).await?;
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM coupon_redemptions WHERE coupon_id = $1 AND tenant_id = $2",
        )
        .bind(coupon_id)
        .bind(tenant_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(cnt)
    }

    pub(super) async fn redeem_fixed_credit_coupon_atomic_impl(
        &self,
        code: &str,
        tenant_id: &TenantId,
        redeemed_by: &str,
        now: OffsetDateTime,
    ) -> Result<(CouponRedemptionRecord, i64), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM coupons WHERE code = $1 FOR UPDATE")
            .bind(code)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Err(StateError::NotFound(format!("coupon '{code}'")));
        };
        let c = row_to_pg_coupon(&row)?;
        if !c.active {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_INACTIVE: coupon is disabled".to_string(),
            }));
        }
        if c.kind != "fixed_credit" {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_CHECKOUT_ONLY: this coupon applies at checkout/top-up".to_string(),
            }));
        }
        if c.starts_at.is_some_and(|s| now < s) {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_NOT_STARTED: coupon is not active yet".to_string(),
            }));
        }
        if c.expires_at.is_some_and(|e| now >= e) {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_EXPIRED: coupon has expired".to_string(),
            }));
        }
        if !c.allowed_tenant_ids.is_empty()
            && !c.allowed_tenant_ids.iter().any(|t| t == tenant_id.as_str())
        {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_NOT_ELIGIBLE: tenant not allowed for this coupon".to_string(),
            }));
        }
        let tenant_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM coupon_redemptions WHERE coupon_id = $1 AND tenant_id = $2",
        )
        .bind(&c.coupon_id)
        .bind(tenant_id.as_str())
        .fetch_one(&mut *tx)
        .await?;
        if tenant_cnt >= c.per_tenant_limit {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_TENANT_LIMIT_REACHED: already redeemed by this tenant".to_string(),
            }));
        }
        if c.first_time_only {
            let topups: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::BIGINT FROM tenant_credit_ledger WHERE tenant_id = $1 AND kind = 'top_up'",
            )
            .bind(tenant_id.as_str())
            .fetch_one(&mut *tx)
            .await?;
            if topups > 0 {
                return Err(StateError::Core(CoreError::InvalidInput {
                    reason: "COUPON_FIRST_TIME_ONLY: only eligible before first top-up".to_string(),
                }));
            }
        }

        let now_str = format_ts(now)?;
        let res = sqlx::query(
            "UPDATE coupons
             SET redeemed_count = redeemed_count + 1, updated_at = $1
             WHERE coupon_id = $2
               AND (max_redemptions IS NULL OR redeemed_count < max_redemptions)",
        )
        .bind(&now_str)
        .bind(&c.coupon_id)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() != 1 {
            return Err(StateError::Core(CoreError::InvalidInput {
                reason: "COUPON_EXHAUSTED: maximum redemptions reached".to_string(),
            }));
        }

        let acct_row = sqlx::query(
            "SELECT balance_nano_usd, lifetime_credited_nano_usd FROM tenant_credit_accounts WHERE tenant_id = $1 FOR UPDATE",
        )
        .bind(tenant_id.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let (prev_bal, prev_cred) = match acct_row {
            Some(r) => (
                r.try_get::<i64, _>("balance_nano_usd")?,
                r.try_get::<i64, _>("lifetime_credited_nano_usd")?,
            ),
            None => (0i64, 0i64),
        };
        let new_bal = prev_bal.saturating_add(c.credit_amount_nano_usd);
        let new_cred = prev_cred.saturating_add(c.credit_amount_nano_usd);
        sqlx::query(
            "INSERT INTO tenant_credit_accounts (
                tenant_id, balance_nano_usd, lifetime_credited_nano_usd, lifetime_debited_nano_usd,
                enforced, updated_at
            ) VALUES ($1,$2,$3,0,1,$4)
            ON CONFLICT(tenant_id) DO UPDATE SET
                balance_nano_usd = EXCLUDED.balance_nano_usd,
                lifetime_credited_nano_usd = EXCLUDED.lifetime_credited_nano_usd,
                updated_at = EXCLUDED.updated_at",
        )
        .bind(tenant_id.as_str())
        .bind(new_bal)
        .bind(new_cred)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let redemption_id = format!("crp_{}", Uuid::new_v4().simple());
        let ledger_entry_id = format!("cle_{}", Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO tenant_credit_ledger (
                entry_id, tenant_id, kind, amount_nano_usd, balance_after_nano_usd,
                external_ref, description, created_at
            ) VALUES ($1,$2,'adjustment',$3,$4,$5,$6,$7)",
        )
        .bind(&ledger_entry_id)
        .bind(tenant_id.as_str())
        .bind(c.credit_amount_nano_usd)
        .bind(new_bal)
        .bind(format!("coupon:{redemption_id}"))
        .bind(format!("Promo coupon {}", c.code))
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        let redemption = CouponRedemptionRecord {
            redemption_id: redemption_id.clone(),
            coupon_id: c.coupon_id.clone(),
            code: c.code.clone(),
            tenant_id: tenant_id.to_string(),
            kind: c.kind.clone(),
            credited_nano_usd: c.credit_amount_nano_usd,
            applied_to_order_id: None,
            ledger_entry_id: Some(ledger_entry_id),
            redeemed_by: redeemed_by.to_string(),
            redeemed_at: now,
        };
        sqlx::query(
            "INSERT INTO coupon_redemptions (
                redemption_id, coupon_id, code, tenant_id, kind, credited_nano_usd,
                applied_to_order_id, ledger_entry_id, redeemed_by, redeemed_at
            ) VALUES ($1,$2,$3,$4,$5,$6,NULL,$7,$8,$9)",
        )
        .bind(&redemption.redemption_id)
        .bind(&redemption.coupon_id)
        .bind(&redemption.code)
        .bind(&redemption.tenant_id)
        .bind(&redemption.kind)
        .bind(redemption.credited_nano_usd)
        .bind(&redemption.ledger_entry_id)
        .bind(&redemption.redeemed_by)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok((redemption, new_bal))
    }

    pub(super) async fn list_cms_revisions_impl(
        &self,
    ) -> Result<Vec<SiteCmsRevisionRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows =
            sqlx::query("SELECT * FROM site_cms_revisions ORDER BY version_seq DESC LIMIT 50")
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_cms).collect()
    }

    pub(super) async fn upsert_cms_draft_impl(
        &self,
        content_json: &serde_json::Value,
        change_note: &str,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<SiteCmsRevisionRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let now_str = format_ts(now)?;
        let content_str = serde_json::to_string(content_json)?;
        let existing_draft = sqlx::query(
            "SELECT revision_id FROM site_cms_revisions WHERE status = 'draft' ORDER BY version_seq DESC LIMIT 1 FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let rev_id = if let Some(row) = existing_draft {
            let rid: String = row.try_get("revision_id")?;
            sqlx::query(
                "UPDATE site_cms_revisions SET content_json = $1, change_note = $2, created_by = $3, created_at = $4 WHERE revision_id = $5",
            )
            .bind(&content_str)
            .bind(change_note)
            .bind(actor)
            .bind(&now_str)
            .bind(&rid)
            .execute(&mut *tx)
            .await?;
            rid
        } else {
            let max_seq: i64 = sqlx::query_scalar(
                "SELECT COALESCE(MAX(version_seq), 0)::BIGINT FROM site_cms_revisions",
            )
            .fetch_one(&mut *tx)
            .await?;
            let rid = format!("cms_{}", Uuid::new_v4().simple());
            sqlx::query(
                "INSERT INTO site_cms_revisions (revision_id, version_seq, status, content_json, change_note, created_by, published_by, created_at, published_at)
                 VALUES ($1,$2,'draft',$3,$4,$5,NULL,$6,NULL)",
            )
            .bind(&rid)
            .bind(max_seq + 1)
            .bind(&content_str)
            .bind(change_note)
            .bind(actor)
            .bind(&now_str)
            .execute(&mut *tx)
            .await?;
            rid
        };
        let saved = sqlx::query("SELECT * FROM site_cms_revisions WHERE revision_id = $1")
            .bind(&rev_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        row_to_pg_cms(&saved)
    }

    pub(super) async fn publish_cms_draft_impl(
        &self,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<SiteCmsRevisionRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(draft_row) = sqlx::query(
            "SELECT * FROM site_cms_revisions WHERE status = 'draft' ORDER BY version_seq DESC LIMIT 1 FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(None);
        };
        let draft_id: String = draft_row.try_get("revision_id")?;
        let now_str = format_ts(now)?;
        sqlx::query("UPDATE site_cms_revisions SET status = 'archived' WHERE status = 'published'")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE site_cms_revisions SET status = 'published', published_by = $1, published_at = $2 WHERE revision_id = $3",
        )
        .bind(actor)
        .bind(&now_str)
        .bind(&draft_id)
        .execute(&mut *tx)
        .await?;
        let saved = sqlx::query("SELECT * FROM site_cms_revisions WHERE revision_id = $1")
            .bind(&draft_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(row_to_pg_cms(&saved)?))
    }

    pub(super) async fn rollback_cms_revision_impl(
        &self,
        revision_id: &str,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<SiteCmsRevisionRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(target_row) =
            sqlx::query("SELECT * FROM site_cms_revisions WHERE revision_id = $1")
                .bind(revision_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let target = row_to_pg_cms(&target_row)?;
        let max_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version_seq), 0)::BIGINT FROM site_cms_revisions",
        )
        .fetch_one(&mut *tx)
        .await?;
        let new_id = format!("cms_{}", Uuid::new_v4().simple());
        let now_str = format_ts(now)?;
        sqlx::query("UPDATE site_cms_revisions SET status = 'archived' WHERE status = 'published'")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO site_cms_revisions (revision_id, version_seq, status, content_json, change_note, created_by, published_by, created_at, published_at)
             VALUES ($1,$2,'published',$3,$4,$5,$5,$6,$6)",
        )
        .bind(&new_id)
        .bind(max_seq + 1)
        .bind(serde_json::to_string(&target.content_json)?)
        .bind(format!("Rollback to v{}", target.version_seq))
        .bind(actor)
        .bind(&now_str)
        .execute(&mut *tx)
        .await?;
        let saved = sqlx::query("SELECT * FROM site_cms_revisions WHERE revision_id = $1")
            .bind(&new_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(row_to_pg_cms(&saved)?))
    }

    pub(super) async fn get_published_cms_impl(
        &self,
    ) -> Result<Option<SiteCmsRevisionRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            "SELECT * FROM site_cms_revisions WHERE status = 'published' ORDER BY version_seq DESC LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_cms).transpose()
    }

    pub(super) async fn create_media_asset_impl(
        &self,
        a: &SiteMediaAssetRecord,
    ) -> Result<SiteMediaAssetRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO site_media_assets (media_id, slot_key, alt_text, content_type, byte_size, sha256, storage_key, uploaded_by, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(&a.media_id)
        .bind(&a.slot_key)
        .bind(&a.alt_text)
        .bind(&a.content_type)
        .bind(a.byte_size)
        .bind(&a.sha256)
        .bind(&a.storage_key)
        .bind(&a.uploaded_by)
        .bind(format_ts(a.created_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(a.clone())
    }

    pub(super) async fn list_media_assets_impl(
        &self,
    ) -> Result<Vec<SiteMediaAssetRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows =
            sqlx::query("SELECT * FROM site_media_assets ORDER BY created_at DESC LIMIT 200")
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        rows.iter().map(row_to_pg_media).collect()
    }

    pub(super) async fn get_media_asset_impl(
        &self,
        media_id: &str,
    ) -> Result<Option<SiteMediaAssetRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query("SELECT * FROM site_media_assets WHERE media_id = $1")
            .bind(media_id)
            .fetch_optional(&mut *tx)
            .await?;
        tx.commit().await?;
        row.as_ref().map(row_to_pg_media).transpose()
    }

    pub(super) async fn delete_media_asset_impl(
        &self,
        media_id: &str,
    ) -> Result<Option<SiteMediaAssetRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM site_media_assets WHERE media_id = $1 FOR UPDATE")
                .bind(media_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let a = row_to_pg_media(&row)?;
        sqlx::query("DELETE FROM site_media_assets WHERE media_id = $1")
            .bind(media_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(a))
    }

    pub(super) async fn list_status_incidents_impl(
        &self,
        public_only: bool,
        now: OffsetDateTime,
    ) -> Result<Vec<StatusIncidentRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = if public_only {
            let cutoff = format_ts(now - TimeDuration::days(30))?;
            sqlx::query(
                "SELECT * FROM status_incidents
                 WHERE status <> 'resolved' OR (resolved_at IS NOT NULL AND resolved_at >= $1)
                 ORDER BY updated_at DESC LIMIT 100",
            )
            .bind(cutoff)
            .fetch_all(&mut *tx)
            .await?
        } else {
            sqlx::query("SELECT * FROM status_incidents ORDER BY updated_at DESC LIMIT 200")
                .fetch_all(&mut *tx)
                .await?
        };
        tx.commit().await?;
        rows.iter().map(row_to_pg_incident).collect()
    }

    pub(super) async fn create_status_incident_impl(
        &self,
        inc: &StatusIncidentRecord,
    ) -> Result<StatusIncidentRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO status_incidents (
                incident_id, title, message, severity, status, is_maintenance,
                affected_components_json, updates_json, scheduled_start_at,
                scheduled_end_at, resolved_at, created_by, created_at, updated_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
        )
        .bind(&inc.incident_id)
        .bind(&inc.title)
        .bind(&inc.message)
        .bind(&inc.severity)
        .bind(&inc.status)
        .bind(inc.is_maintenance)
        .bind(serde_json::to_string(&inc.affected_components)?)
        .bind(serde_json::to_string(&inc.updates)?)
        .bind(inc.scheduled_start_at.map(format_ts).transpose()?)
        .bind(inc.scheduled_end_at.map(format_ts).transpose()?)
        .bind(inc.resolved_at.map(format_ts).transpose()?)
        .bind(&inc.created_by)
        .bind(format_ts(inc.created_at)?)
        .bind(format_ts(inc.updated_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(inc.clone())
    }

    pub(super) async fn update_status_incident_impl(
        &self,
        incident_id: &str,
        status: Option<&str>,
        severity: Option<&str>,
        update_message: Option<&str>,
        actor: &str,
        now: OffsetDateTime,
    ) -> Result<Option<StatusIncidentRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM status_incidents WHERE incident_id = $1 FOR UPDATE")
                .bind(incident_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let mut inc = row_to_pg_incident(&row)?;
        if let Some(st) = status {
            inc.status = st.to_string();
            inc.resolved_at = if st == "resolved" { Some(now) } else { None };
        }
        if let Some(sev) = severity {
            inc.severity = sev.to_string();
        }
        let now_str = format_ts(now)?;
        if let Some(msg) = update_message.filter(|s| !s.trim().is_empty()) {
            inc.updates.push(serde_json::json!({
                "at": now_str,
                "status": inc.status,
                "message": msg.trim(),
                "actor": actor,
            }));
        }
        inc.updated_at = now;
        sqlx::query(
            "UPDATE status_incidents SET status = $1, severity = $2, updates_json = $3, resolved_at = $4, updated_at = $5 WHERE incident_id = $6",
        )
        .bind(&inc.status)
        .bind(&inc.severity)
        .bind(serde_json::to_string(&inc.updates)?)
        .bind(inc.resolved_at.map(format_ts).transpose()?)
        .bind(&now_str)
        .bind(incident_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(inc))
    }

    pub(super) async fn delete_status_incident_impl(
        &self,
        incident_id: &str,
    ) -> Result<Option<StatusIncidentRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM status_incidents WHERE incident_id = $1 FOR UPDATE")
                .bind(incident_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let inc = row_to_pg_incident(&row)?;
        sqlx::query("DELETE FROM status_incidents WHERE incident_id = $1")
            .bind(incident_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(inc))
    }

    pub(super) async fn list_changelog_entries_impl(
        &self,
        published_only: bool,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<ChangelogEntryRecord>, u64), StateError> {
        let mut tx = self.begin_system_tx().await?;
        let (total, rows) = if published_only {
            let t: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::BIGINT FROM changelog_entries WHERE published = TRUE",
            )
            .fetch_one(&mut *tx)
            .await?;
            let r = sqlx::query(
                "SELECT * FROM changelog_entries WHERE published = TRUE ORDER BY published_at DESC, created_at DESC LIMIT $1 OFFSET $2",
            )
            .bind(limit.clamp(1, 200) as i64)
            .bind(offset as i64)
            .fetch_all(&mut *tx)
            .await?;
            (t, r)
        } else {
            let t: i64 = sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM changelog_entries")
                .fetch_one(&mut *tx)
                .await?;
            let r = sqlx::query(
                "SELECT * FROM changelog_entries ORDER BY created_at DESC LIMIT $1 OFFSET $2",
            )
            .bind(limit.clamp(1, 200) as i64)
            .bind(offset as i64)
            .fetch_all(&mut *tx)
            .await?;
            (t, r)
        };
        tx.commit().await?;
        let items = rows
            .iter()
            .map(row_to_pg_changelog)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((items, total.max(0) as u64))
    }

    pub(super) async fn create_changelog_entry_impl(
        &self,
        e: &ChangelogEntryRecord,
    ) -> Result<ChangelogEntryRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO changelog_entries (entry_id, slug, version_tag, title, category, summary_md, published, published_at, created_by, created_at, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(&e.entry_id)
        .bind(&e.slug)
        .bind(&e.version_tag)
        .bind(&e.title)
        .bind(&e.category)
        .bind(&e.summary_md)
        .bind(e.published)
        .bind(e.published_at.map(format_ts).transpose()?)
        .bind(&e.created_by)
        .bind(format_ts(e.created_at)?)
        .bind(format_ts(e.updated_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(e.clone())
    }

    pub(super) async fn update_changelog_entry_impl(
        &self,
        entry_id: &str,
        title: Option<&str>,
        summary_md: Option<&str>,
        category: Option<&str>,
        published: Option<bool>,
        now: OffsetDateTime,
    ) -> Result<Option<ChangelogEntryRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM changelog_entries WHERE entry_id = $1 FOR UPDATE")
                .bind(entry_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let mut e = row_to_pg_changelog(&row)?;
        if let Some(t) = title {
            e.title = t.to_string();
        }
        if let Some(s) = summary_md {
            e.summary_md = s.to_string();
        }
        if let Some(c) = category {
            e.category = c.to_string();
        }
        if let Some(p) = published {
            e.published = p;
            if p && e.published_at.is_none() {
                e.published_at = Some(now);
            } else if !p {
                e.published_at = None;
            }
        }
        e.updated_at = now;
        sqlx::query(
            "UPDATE changelog_entries SET title = $1, summary_md = $2, category = $3, published = $4, published_at = $5, updated_at = $6 WHERE entry_id = $7",
        )
        .bind(&e.title)
        .bind(&e.summary_md)
        .bind(&e.category)
        .bind(e.published)
        .bind(e.published_at.map(format_ts).transpose()?)
        .bind(format_ts(e.updated_at)?)
        .bind(entry_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(e))
    }

    pub(super) async fn delete_changelog_entry_impl(
        &self,
        entry_id: &str,
    ) -> Result<Option<ChangelogEntryRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) =
            sqlx::query("SELECT * FROM changelog_entries WHERE entry_id = $1 FOR UPDATE")
                .bind(entry_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            return Ok(None);
        };
        let e = row_to_pg_changelog(&row)?;
        sqlx::query("DELETE FROM changelog_entries WHERE entry_id = $1")
            .bind(entry_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(e))
    }

    pub(super) async fn list_credit_packs_impl(
        &self,
        active_only: bool,
    ) -> Result<Vec<CreditPackRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let rows = if active_only {
            sqlx::query(
                "SELECT * FROM credit_packs WHERE active = TRUE ORDER BY sort_order ASC, label ASC",
            )
            .fetch_all(&mut *tx)
            .await?
        } else {
            sqlx::query("SELECT * FROM credit_packs ORDER BY sort_order ASC, label ASC")
                .fetch_all(&mut *tx)
                .await?
        };
        tx.commit().await?;
        rows.iter().map(row_to_pg_pack).collect()
    }

    pub(super) async fn create_credit_pack_impl(
        &self,
        p: &CreditPackRecord,
    ) -> Result<CreditPackRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        sqlx::query(
            "INSERT INTO credit_packs (pack_id, currency, label, amount_minor, credit_value_nano_usd, bonus_bps, badge_text, sort_order, active, updated_by, updated_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(&p.pack_id)
        .bind(&p.currency)
        .bind(&p.label)
        .bind(p.amount_minor)
        .bind(p.credit_value_nano_usd)
        .bind(p.bonus_bps)
        .bind(&p.badge_text)
        .bind(p.sort_order)
        .bind(p.active)
        .bind(&p.updated_by)
        .bind(format_ts(p.updated_at)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(p.clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn update_credit_pack_impl(
        &self,
        pack_id: &str,
        label: Option<&str>,
        amount_minor: Option<i64>,
        credit_value_nano_usd: Option<i64>,
        bonus_bps: Option<i32>,
        badge_text: Option<&str>,
        sort_order: Option<i32>,
        active: Option<bool>,
        updated_by: &str,
        now: OffsetDateTime,
    ) -> Result<Option<CreditPackRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM credit_packs WHERE pack_id = $1 FOR UPDATE")
            .bind(pack_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let mut p = row_to_pg_pack(&row)?;
        if let Some(v) = label {
            p.label = v.to_string();
        }
        if let Some(v) = amount_minor {
            p.amount_minor = v;
        }
        if let Some(v) = credit_value_nano_usd {
            p.credit_value_nano_usd = v;
        }
        if let Some(v) = bonus_bps {
            p.bonus_bps = v;
        }
        if let Some(v) = badge_text {
            p.badge_text = v.to_string();
        }
        if let Some(v) = sort_order {
            p.sort_order = v;
        }
        if let Some(v) = active {
            p.active = v;
        }
        p.updated_by = updated_by.to_string();
        p.updated_at = now;
        sqlx::query(
            "UPDATE credit_packs SET label=$1, amount_minor=$2, credit_value_nano_usd=$3, bonus_bps=$4, badge_text=$5, sort_order=$6, active=$7, updated_by=$8, updated_at=$9 WHERE pack_id=$10",
        )
        .bind(&p.label)
        .bind(p.amount_minor)
        .bind(p.credit_value_nano_usd)
        .bind(p.bonus_bps)
        .bind(&p.badge_text)
        .bind(p.sort_order)
        .bind(p.active)
        .bind(&p.updated_by)
        .bind(format_ts(p.updated_at)?)
        .bind(pack_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(p))
    }

    pub(super) async fn delete_credit_pack_impl(
        &self,
        pack_id: &str,
    ) -> Result<Option<CreditPackRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let Some(row) = sqlx::query("SELECT * FROM credit_packs WHERE pack_id = $1 FOR UPDATE")
            .bind(pack_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(None);
        };
        let p = row_to_pg_pack(&row)?;
        sqlx::query("DELETE FROM credit_packs WHERE pack_id = $1")
            .bind(pack_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(p))
    }
}
