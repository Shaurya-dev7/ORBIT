use orbit_core::{
    compute_invoice_tax_breakdown, format_invoice_number, indian_financial_year_code,
    BillingInvoiceRecord, CheckoutOrderRecord, CheckoutOrderStatus, PaymentProvider,
    PlatformSettings, TenantId, TenantProfile,
};
use sqlx::{Postgres, Row, Transaction};
use time::OffsetDateTime;

use super::{format_ts, parse_ts, PostgresStore};
use crate::error::StateError;
use crate::store::IssueInvoiceParams;

impl PostgresStore {
    pub(crate) async fn create_checkout_order_impl(
        &self,
        order: &CheckoutOrderRecord,
    ) -> Result<CheckoutOrderRecord, StateError> {
        let mut tx = self.begin_tenant_tx(order.tenant_id.as_str()).await?;
        let created_at = format_ts(order.created_at)?;
        let updated_at = format_ts(order.updated_at)?;
        sqlx::query(
            r#"
            INSERT INTO payment_checkout_orders (
                order_id, tenant_id, provider, pack_id, currency,
                amount_minor_units, expected_nano_usd, status,
                external_payment_id, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
        )
        .bind(&order.order_id)
        .bind(order.tenant_id.as_str())
        .bind(order.provider.as_str())
        .bind(&order.pack_id)
        .bind(&order.currency)
        .bind(order.amount_minor_units)
        .bind(order.expected_nano_usd)
        .bind(order.status.as_str())
        .bind(&order.external_payment_id)
        .bind(&created_at)
        .bind(&updated_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(order.clone())
    }

    pub(crate) async fn get_checkout_order_impl(
        &self,
        order_id: &str,
    ) -> Result<Option<CheckoutOrderRecord>, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let row = sqlx::query(
            r#"
            SELECT order_id, tenant_id, provider, pack_id, currency,
                   amount_minor_units, expected_nano_usd, status,
                   external_payment_id, created_at, updated_at
            FROM payment_checkout_orders
            WHERE order_id = $1
            "#,
        )
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let tenant_id = TenantId::new(row.get::<String, _>("tenant_id"))?;
        let provider = PaymentProvider::parse(&row.get::<String, _>("provider"))?;
        let status = CheckoutOrderStatus::parse(&row.get::<String, _>("status"))?;
        Ok(Some(CheckoutOrderRecord {
            order_id: row.get("order_id"),
            tenant_id,
            provider,
            pack_id: row.get("pack_id"),
            currency: row.get("currency"),
            amount_minor_units: row.get("amount_minor_units"),
            expected_nano_usd: row.get("expected_nano_usd"),
            status,
            external_payment_id: row.get("external_payment_id"),
            created_at: parse_ts(&row.get::<String, _>("created_at"))?,
            updated_at: parse_ts(&row.get::<String, _>("updated_at"))?,
        }))
    }

    pub(crate) async fn update_checkout_order_status_impl(
        &self,
        order_id: &str,
        status: CheckoutOrderStatus,
        external_payment_id: Option<&str>,
        now: OffsetDateTime,
    ) -> Result<CheckoutOrderRecord, StateError> {
        let mut tx = self.begin_system_tx().await?;
        let updated_at = format_ts(now)?;
        let res = sqlx::query(
            r#"
            UPDATE payment_checkout_orders
            SET status = $1,
                external_payment_id = COALESCE($2, external_payment_id),
                updated_at = $3
            WHERE order_id = $4
            "#,
        )
        .bind(status.as_str())
        .bind(external_payment_id)
        .bind(&updated_at)
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StateError::NotFound(format!(
                "checkout order '{order_id}' not found"
            )));
        }
        tx.commit().await?;
        self.get_checkout_order_impl(order_id)
            .await?
            .ok_or_else(|| StateError::NotFound(format!("checkout order '{order_id}' not found")))
    }

    pub(crate) async fn issue_or_get_billing_invoice_impl(
        &self,
        params: IssueInvoiceParams,
    ) -> Result<(BillingInvoiceRecord, bool), StateError> {
        let mut tx = self.begin_tenant_tx(params.tenant_id.as_str()).await?;

        if let Some(row) =
            sqlx::query("SELECT invoice_json FROM billing_invoices WHERE external_ref = $1 LIMIT 1")
                .bind(&params.external_ref)
                .fetch_optional(&mut *tx)
                .await?
        {
            let json_str: String = row.get("invoice_json");
            let existing: BillingInvoiceRecord = serde_json::from_str(&json_str)?;
            tx.commit().await?;
            return Ok((existing, false));
        }

        let record = build_and_insert_invoice_tx(&mut tx, &params).await?;
        tx.commit().await?;
        Ok((record, true))
    }

    pub(crate) async fn list_tenant_billing_invoices_impl(
        &self,
        tenant_id: &TenantId,
        limit: usize,
    ) -> Result<Vec<BillingInvoiceRecord>, StateError> {
        let cap = limit.clamp(1, 200) as i64;
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let rows = sqlx::query(
            r#"
            SELECT invoice_json
            FROM billing_invoices
            WHERE tenant_id = $1
            ORDER BY issued_at DESC, sequence_no DESC
            LIMIT $2
            "#,
        )
        .bind(tenant_id.as_str())
        .bind(cap)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let json_str: String = row.get("invoice_json");
            out.push(serde_json::from_str(&json_str)?);
        }
        Ok(out)
    }

    pub(crate) async fn get_tenant_billing_invoice_impl(
        &self,
        tenant_id: &TenantId,
        invoice_id: &str,
    ) -> Result<Option<BillingInvoiceRecord>, StateError> {
        let mut tx = self.begin_tenant_tx(tenant_id.as_str()).await?;
        let row = sqlx::query(
            r#"
            SELECT invoice_json
            FROM billing_invoices
            WHERE tenant_id = $1 AND invoice_id = $2
            LIMIT 1
            "#,
        )
        .bind(tenant_id.as_str())
        .bind(invoice_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let json_str: String = row.get("invoice_json");
        Ok(Some(serde_json::from_str(&json_str)?))
    }

    pub(crate) async fn list_admin_billing_invoices_impl(
        &self,
        fy_code: Option<&str>,
        tenant_id: Option<&TenantId>,
        limit: usize,
    ) -> Result<Vec<BillingInvoiceRecord>, StateError> {
        let cap = limit.clamp(1, 500) as i64;
        let mut tx = self.begin_system_tx().await?;
        let rows = sqlx::query(
            r#"
            SELECT invoice_json
            FROM billing_invoices
            WHERE ($1::TEXT IS NULL OR fy_code = $1)
              AND ($2::TEXT IS NULL OR tenant_id = $2)
            ORDER BY issued_at DESC, sequence_no DESC
            LIMIT $3
            "#,
        )
        .bind(fy_code.map(str::trim).filter(|s| !s.is_empty()))
        .bind(tenant_id.map(TenantId::as_str))
        .bind(cap)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let json_str: String = row.get("invoice_json");
            out.push(serde_json::from_str(&json_str)?);
        }
        Ok(out)
    }
}

async fn build_and_insert_invoice_tx(
    tx: &mut Transaction<'_, Postgres>,
    params: &IssueInvoiceParams,
) -> Result<BillingInvoiceRecord, StateError> {
    let settings_row =
        sqlx::query("SELECT settings_json FROM platform_settings WHERE singleton_id = 1")
            .fetch_optional(&mut **tx)
            .await?;
    let settings: PlatformSettings = match settings_row {
        Some(r) => serde_json::from_str(&r.get::<String, _>("settings_json"))?,
        None => PlatformSettings::default_at(params.now),
    };
    let supplier = settings.supplier_tax;

    let profile_row = sqlx::query("SELECT profile_json FROM tenant_profiles WHERE tenant_id = $1")
        .bind(params.tenant_id.as_str())
        .fetch_optional(&mut **tx)
        .await?;
    let profile: Option<TenantProfile> = match profile_row {
        Some(r) => Some(serde_json::from_str(&r.get::<String, _>("profile_json"))?),
        None => None,
    };

    let buyer_country = profile
        .as_ref()
        .and_then(|p| p.billing.country_code.as_deref());
    let buyer_state = profile
        .as_ref()
        .and_then(|p| p.billing.state_code.as_deref());
    let buyer_gstin = profile.as_ref().and_then(|p| p.billing.gstin.as_deref());

    let breakdown = compute_invoice_tax_breakdown(
        params.amount_minor_units,
        &params.currency,
        &supplier,
        buyer_country,
        buyer_state,
        buyer_gstin,
    )?;

    let fy_code = indian_financial_year_code(params.now);
    let seq_row = sqlx::query(
        r#"
        INSERT INTO invoice_fy_sequences (fy_code, last_seq)
        VALUES ($1, 1)
        ON CONFLICT(fy_code) DO UPDATE SET last_seq = invoice_fy_sequences.last_seq + 1
        RETURNING last_seq
        "#,
    )
    .bind(&fy_code)
    .fetch_one(&mut **tx)
    .await?;
    let seq = seq_row.get::<i64, _>("last_seq").max(1) as u64;
    let invoice_number = format_invoice_number(&supplier.invoice_prefix, &fy_code, seq)?;

    let supplier_snapshot_json = serde_json::json!({
        "legal_name": supplier.legal_name,
        "address": supplier.address,
        "state_name": supplier.state_name,
        "state_code": supplier.state_code,
        "sac_code": supplier.sac_code,
        "gst_registered": supplier.gst_registered,
        "supplier_gstin": supplier.supplier_gstin,
        "gst_rate_bps": supplier.gst_rate_bps,
        "prices_gst_inclusive": supplier.prices_gst_inclusive,
    });
    let buyer_snapshot_json = match &profile {
        Some(p) => serde_json::json!({
            "tenant_id": p.tenant_id.as_str(),
            "account_type": p.account_type.as_str(),
            "legal_name": p.billing.legal_entity_name.clone().or_else(|| p.organization_name.clone()).unwrap_or_else(|| p.workspace_name.clone()),
            "billing_email": p.billing.billing_email,
            "country_code": p.billing.country_code,
            "state_code": p.billing.state_code,
            "billing_address": p.billing.billing_address,
            "gstin": p.billing.gstin,
        }),
        None => serde_json::json!({
            "tenant_id": params.tenant_id.as_str(),
            "legal_name": params.tenant_id.as_str(),
        }),
    };

    let record = BillingInvoiceRecord {
        invoice_id: params.invoice_id.clone(),
        invoice_number: invoice_number.clone(),
        fy_code: fy_code.clone(),
        sequence_no: seq,
        tenant_id: params.tenant_id.clone(),
        external_ref: params.external_ref.clone(),
        provider: params.provider,
        external_payment_id: params.external_payment_id.clone(),
        document_kind: breakdown.document_kind,
        tax_mode: breakdown.tax_mode,
        currency: params.currency.trim().to_ascii_uppercase(),
        taxable_minor_units: breakdown.taxable_minor_units,
        cgst_minor_units: breakdown.cgst_minor_units,
        sgst_minor_units: breakdown.sgst_minor_units,
        igst_minor_units: breakdown.igst_minor_units,
        total_minor_units: breakdown.total_minor_units,
        credited_nano_usd: params.credited_nano_usd,
        sac_code: supplier.sac_code,
        reverse_charge: breakdown.reverse_charge,
        place_of_supply: breakdown.place_of_supply,
        supplier_snapshot_json,
        buyer_snapshot_json,
        line_description: params.line_description.clone(),
        issued_at: params.now,
    };

    let invoice_json = serde_json::to_string(&record)?;
    let issued_at = format_ts(record.issued_at)?;

    sqlx::query(
        r#"
        INSERT INTO billing_invoices (
            invoice_id, invoice_number, fy_code, sequence_no, tenant_id,
            external_ref, provider, external_payment_id, document_kind,
            currency, total_minor_units, credited_nano_usd, invoice_json, issued_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
        "#,
    )
    .bind(&record.invoice_id)
    .bind(&record.invoice_number)
    .bind(&record.fy_code)
    .bind(record.sequence_no as i64)
    .bind(record.tenant_id.as_str())
    .bind(&record.external_ref)
    .bind(record.provider.as_str())
    .bind(&record.external_payment_id)
    .bind(record.document_kind.as_str())
    .bind(&record.currency)
    .bind(record.total_minor_units)
    .bind(record.credited_nano_usd)
    .bind(&invoice_json)
    .bind(&issued_at)
    .execute(&mut **tx)
    .await?;

    Ok(record)
}
