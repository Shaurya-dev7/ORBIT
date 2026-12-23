//! Pure Indian FY sequential invoicing, CGST Rule 46 math, and checkout order types (`orbit-core`).
//!
//! Zero I/O, zero network, zero system-clock calls, and zero floating-point arithmetic.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::admin::PaymentProvider;
use crate::auth::TenantId;
use crate::cloud::validate_and_normalize_gstin;
use crate::error::CoreError;

/// Default Indian GST SAC for cloud software & IT infrastructure services.
pub const DEFAULT_SUPPLIER_SAC_CODE: &str = "998315";

/// Default GST rate in basis points (18.00%).
pub const DEFAULT_GST_RATE_BPS: u32 = 1800;

/// Maximum invoice number length under CGST Rule 46(b).
pub const MAX_RULE46_INVOICE_NUMBER_LEN: usize = 16;

/// Returns the Indian Financial Year code (`"YY-YY"`, April 1 – March 31) for `ts`.
#[must_use]
pub fn indian_financial_year_code(ts: OffsetDateTime) -> String {
    let year = ts.year();
    let month = ts.month() as u8;
    let start_year = if month >= 4 { year } else { year - 1 };
    let end_year = start_year + 1;
    format!(
        "{:02}-{:02}",
        start_year.rem_euclid(100),
        end_year.rem_euclid(100)
    )
}

/// Formats a sequential Rule 46 invoice number (`"{prefix}/{fy_code}/{seq:04}"`) and enforces `<= 16` chars.
pub fn format_invoice_number(prefix: &str, fy_code: &str, seq: u64) -> Result<String, CoreError> {
    let p = prefix.trim().to_ascii_uppercase();
    if p.is_empty()
        || p.len() > 4
        || !p
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(CoreError::InvalidInput {
            reason: "invoice_prefix must be 1..=4 uppercase ASCII alphanumeric characters"
                .to_string(),
        });
    }
    if seq == 0 {
        return Err(CoreError::InvalidInput {
            reason: "invoice sequence must be >= 1".to_string(),
        });
    }
    let formatted = format!("{p}/{fy_code}/{seq:04}");
    if formatted.len() > MAX_RULE46_INVOICE_NUMBER_LEN {
        return Err(CoreError::InvalidInput {
            reason: "INVOICE_NUMBER_TOO_LONG".to_string(),
        });
    }
    Ok(formatted)
}

fn default_supplier_legal_name() -> String {
    "ORBIT Systems".to_string()
}

fn default_supplier_address() -> String {
    "Bhubaneswar, Odisha 751001, India".to_string()
}

fn default_supplier_state_name() -> String {
    "Odisha".to_string()
}

fn default_supplier_state_code() -> String {
    "21".to_string()
}

fn default_sac_code() -> String {
    DEFAULT_SUPPLIER_SAC_CODE.to_string()
}

fn default_gst_rate_bps() -> u32 {
    DEFAULT_GST_RATE_BPS
}

fn default_true() -> bool {
    true
}

fn default_invoice_prefix() -> String {
    "ORB".to_string()
}

/// Supplier tax & CGST Rule 46 invoicing configuration stored in `PlatformSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierTaxConfig {
    #[serde(default = "default_supplier_legal_name")]
    pub legal_name: String,
    #[serde(default = "default_supplier_address")]
    pub address: String,
    #[serde(default = "default_supplier_state_name")]
    pub state_name: String,
    #[serde(default = "default_supplier_state_code")]
    pub state_code: String,
    #[serde(default = "default_sac_code")]
    pub sac_code: String,
    #[serde(default)]
    pub gst_registered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_gstin: Option<String>,
    #[serde(default = "default_gst_rate_bps")]
    pub gst_rate_bps: u32,
    #[serde(default = "default_true")]
    pub prices_gst_inclusive: bool,
    #[serde(default = "default_invoice_prefix")]
    pub invoice_prefix: String,
}

impl Default for SupplierTaxConfig {
    fn default() -> Self {
        Self {
            legal_name: default_supplier_legal_name(),
            address: default_supplier_address(),
            state_name: default_supplier_state_name(),
            state_code: default_supplier_state_code(),
            sac_code: default_sac_code(),
            gst_registered: false,
            supplier_gstin: None,
            gst_rate_bps: DEFAULT_GST_RATE_BPS,
            prices_gst_inclusive: true,
            invoice_prefix: default_invoice_prefix(),
        }
    }
}

impl SupplierTaxConfig {
    /// Validates supplier tax configuration and normalizes `invoice_prefix` / `supplier_gstin`.
    pub fn validate_and_normalize(&mut self) -> Result<(), CoreError> {
        let legal = self.legal_name.trim();
        if legal.is_empty() || legal.chars().count() > 160 {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.legal_name must be 1..=160 characters".to_string(),
            });
        }
        self.legal_name = legal.to_string();

        let addr = self.address.trim();
        if addr.is_empty() || addr.chars().count() > 400 {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.address must be 1..=400 characters".to_string(),
            });
        }
        self.address = addr.to_string();

        let sc = self.state_code.trim();
        if sc.len() != 2 || !sc.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.state_code must be a 2-digit GST state code".to_string(),
            });
        }
        self.state_code = sc.to_string();

        let sac = self.sac_code.trim();
        if sac.is_empty() || sac.len() > 16 {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.sac_code must be 1..=16 characters".to_string(),
            });
        }
        self.sac_code = sac.to_string();

        if self.gst_rate_bps > 10_000 {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.gst_rate_bps must be <= 10000".to_string(),
            });
        }

        let prefix = self.invoice_prefix.trim().to_ascii_uppercase();
        if prefix.is_empty()
            || prefix.len() > 4
            || !prefix
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.invoice_prefix must be 1..=4 uppercase ASCII alphanumeric characters".to_string(),
            });
        }
        self.invoice_prefix = prefix;

        if let Some(raw_gstin) = self.supplier_gstin.as_deref() {
            let trimmed = raw_gstin.trim();
            if trimmed.is_empty() {
                self.supplier_gstin = None;
            } else {
                self.supplier_gstin = Some(validate_and_normalize_gstin(trimmed)?);
            }
        }
        if self.gst_registered && self.supplier_gstin.is_none() {
            return Err(CoreError::InvalidInput {
                reason: "supplier_tax.supplier_gstin is required when gst_registered is true"
                    .to_string(),
            });
        }

        Ok(())
    }
}

/// Invoice document category under Indian GST & international MoR rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceDocumentKind {
    BillOfSupply,
    TaxInvoice,
    ExportReceipt,
}

impl InvoiceDocumentKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BillOfSupply => "bill_of_supply",
            Self::TaxInvoice => "tax_invoice",
            Self::ExportReceipt => "export_receipt",
        }
    }
}

/// Tax treatment applied to the invoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceTaxMode {
    UnregisteredBillOfSupply,
    IntraStateCgstSgst,
    InterStateIgst,
    ZeroRatedExportMor,
}

impl InvoiceTaxMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnregisteredBillOfSupply => "unregistered_bill_of_supply",
            Self::IntraStateCgstSgst => "intra_state_cgst_sgst",
            Self::InterStateIgst => "inter_state_igst",
            Self::ZeroRatedExportMor => "zero_rated_export_mor",
        }
    }
}

/// Exact integer tax breakdown result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceTaxBreakdown {
    pub document_kind: InvoiceDocumentKind,
    pub tax_mode: InvoiceTaxMode,
    pub place_of_supply: String,
    pub taxable_minor_units: i64,
    pub cgst_minor_units: i64,
    pub sgst_minor_units: i64,
    pub igst_minor_units: i64,
    pub total_minor_units: i64,
    pub reverse_charge: bool,
}

/// Normalizes an optional 2-digit GST state code (`"01"`..=`"99"`).
fn normalize_state_code(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()) && s != "00" {
        Some(s.to_string())
    } else {
        None
    }
}

/// Computes exact integer CGST/SGST/IGST/Bill-of-Supply/Export breakdown with zero floating-point math.
pub fn compute_invoice_tax_breakdown(
    amount_minor_units: i64,
    currency: &str,
    supplier: &SupplierTaxConfig,
    buyer_country: Option<&str>,
    buyer_state_code: Option<&str>,
    buyer_gstin: Option<&str>,
) -> Result<InvoiceTaxBreakdown, CoreError> {
    if amount_minor_units <= 0 {
        return Err(CoreError::InvalidInput {
            reason: "amount_minor_units must be positive".to_string(),
        });
    }

    let currency_upper = currency.trim().to_ascii_uppercase();
    let buyer_country_upper = buyer_country
        .map(|c| c.trim().to_ascii_uppercase())
        .filter(|c| !c.is_empty());

    let pos_from_gstin = match buyer_gstin.map(str::trim).filter(|s| !s.is_empty()) {
        Some(g) => {
            let norm = validate_and_normalize_gstin(g)?;
            Some(norm[0..2].to_string())
        }
        None => None,
    };

    let place_of_supply = pos_from_gstin
        .or_else(|| normalize_state_code(buyer_state_code))
        .unwrap_or_else(|| supplier.state_code.clone());

    let is_export =
        currency_upper != "INR" || buyer_country_upper.as_deref().is_some_and(|c| c != "IN");

    if is_export {
        let pos = buyer_country_upper.unwrap_or_else(|| "Export".to_string());
        return Ok(InvoiceTaxBreakdown {
            document_kind: InvoiceDocumentKind::ExportReceipt,
            tax_mode: InvoiceTaxMode::ZeroRatedExportMor,
            place_of_supply: pos,
            taxable_minor_units: amount_minor_units,
            cgst_minor_units: 0,
            sgst_minor_units: 0,
            igst_minor_units: 0,
            total_minor_units: amount_minor_units,
            reverse_charge: false,
        });
    }

    if !supplier.gst_registered {
        return Ok(InvoiceTaxBreakdown {
            document_kind: InvoiceDocumentKind::BillOfSupply,
            tax_mode: InvoiceTaxMode::UnregisteredBillOfSupply,
            place_of_supply,
            taxable_minor_units: amount_minor_units,
            cgst_minor_units: 0,
            sgst_minor_units: 0,
            igst_minor_units: 0,
            total_minor_units: amount_minor_units,
            reverse_charge: false,
        });
    }

    let rate_bps = i128::from(supplier.gst_rate_bps);
    let (taxable, tax_total, total) = if supplier.prices_gst_inclusive {
        let total = amount_minor_units;
        let denom = 10_000i128 + rate_bps;
        let taxable = ((i128::from(total) * 10_000 + denom / 2) / denom) as i64;
        let tax_total = total - taxable;
        (taxable, tax_total, total)
    } else {
        let taxable = amount_minor_units;
        let tax_total = ((i128::from(taxable) * rate_bps + 5_000) / 10_000) as i64;
        let total = taxable + tax_total;
        (taxable, tax_total, total)
    };

    if place_of_supply == supplier.state_code {
        let cgst = tax_total / 2;
        let sgst = tax_total - cgst;
        Ok(InvoiceTaxBreakdown {
            document_kind: InvoiceDocumentKind::TaxInvoice,
            tax_mode: InvoiceTaxMode::IntraStateCgstSgst,
            place_of_supply,
            taxable_minor_units: taxable,
            cgst_minor_units: cgst,
            sgst_minor_units: sgst,
            igst_minor_units: 0,
            total_minor_units: total,
            reverse_charge: false,
        })
    } else {
        Ok(InvoiceTaxBreakdown {
            document_kind: InvoiceDocumentKind::TaxInvoice,
            tax_mode: InvoiceTaxMode::InterStateIgst,
            place_of_supply,
            taxable_minor_units: taxable,
            cgst_minor_units: 0,
            sgst_minor_units: 0,
            igst_minor_units: tax_total,
            total_minor_units: total,
            reverse_charge: false,
        })
    }
}

/// Server-side checkout order lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutOrderStatus {
    Created,
    Verified,
    Paid,
    Failed,
}

impl CheckoutOrderStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Verified => "verified",
            Self::Paid => "paid",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "created" => Ok(Self::Created),
            "verified" => Ok(Self::Verified),
            "paid" => Ok(Self::Paid),
            "failed" => Ok(Self::Failed),
            other => Err(CoreError::InvalidInput {
                reason: format!("invalid checkout_order_status '{other}'"),
            }),
        }
    }
}

/// Server-persisted Razorpay or Dodo checkout order (never consumes invoice sequences).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutOrderRecord {
    pub order_id: String,
    pub tenant_id: TenantId,
    pub provider: PaymentProvider,
    pub pack_id: String,
    pub currency: String,
    pub amount_minor_units: i64,
    pub expected_nano_usd: i64,
    pub status: CheckoutOrderStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_payment_id: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// Finalized CGST Rule 46 sequential invoice or MoR export receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingInvoiceRecord {
    pub invoice_id: String,
    pub invoice_number: String,
    pub fy_code: String,
    pub sequence_no: u64,
    pub tenant_id: TenantId,
    pub external_ref: String,
    pub provider: PaymentProvider,
    pub external_payment_id: String,
    pub document_kind: InvoiceDocumentKind,
    pub tax_mode: InvoiceTaxMode,
    pub currency: String,
    pub taxable_minor_units: i64,
    pub cgst_minor_units: i64,
    pub sgst_minor_units: i64,
    pub igst_minor_units: i64,
    pub total_minor_units: i64,
    pub credited_nano_usd: i64,
    pub sac_code: String,
    pub reverse_charge: bool,
    pub place_of_supply: String,
    pub supplier_snapshot_json: serde_json::Value,
    pub buyer_snapshot_json: serde_json::Value,
    pub line_description: String,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
}
