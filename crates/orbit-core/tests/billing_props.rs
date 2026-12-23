use orbit_core::{
    compute_invoice_tax_breakdown, format_invoice_number, indian_financial_year_code,
    InvoiceDocumentKind, InvoiceTaxMode, SupplierTaxConfig,
};
use time::{Date, Month, OffsetDateTime, Time};

fn utc_dt(year: i32, month: Month, day: u8) -> OffsetDateTime {
    Date::from_calendar_date(year, month, day)
        .unwrap()
        .with_time(Time::MIDNIGHT)
        .assume_utc()
}

#[test]
fn indian_fy_boundary_and_rule46_invoice_number_checks() {
    assert_eq!(
        indian_financial_year_code(utc_dt(2026, Month::March, 31)),
        "25-26"
    );
    assert_eq!(
        indian_financial_year_code(utc_dt(2026, Month::April, 1)),
        "26-27"
    );
    assert_eq!(
        indian_financial_year_code(utc_dt(2026, Month::December, 23)),
        "26-27"
    );
    assert_eq!(
        indian_financial_year_code(utc_dt(2027, Month::February, 15)),
        "26-27"
    );

    let inv = format_invoice_number("orb", "26-27", 1).expect("valid invoice number");
    assert_eq!(inv, "ORB/26-27/0001");
    assert!(inv.len() <= 16);

    // 4-char prefix + "/26-27/" (7) + 6-digit seq = 17 chars -> rejected under Rule 46(b)
    assert!(format_invoice_number("ORBT", "26-27", 100_000).is_err());
}

#[test]
fn tax_breakdown_four_modes_exact_integer_math() {
    let mut supplier = SupplierTaxConfig::default();

    // 1. Unregistered INR -> BillOfSupply, zero tax
    let b1 = compute_invoice_tax_breakdown(200_000, "INR", &supplier, Some("IN"), Some("21"), None)
        .expect("bill of supply");
    assert_eq!(b1.document_kind, InvoiceDocumentKind::BillOfSupply);
    assert_eq!(b1.tax_mode, InvoiceTaxMode::UnregisteredBillOfSupply);
    assert_eq!(b1.taxable_minor_units, 200_000);
    assert_eq!(b1.cgst_minor_units, 0);
    assert_eq!(b1.sgst_minor_units, 0);
    assert_eq!(b1.igst_minor_units, 0);
    assert_eq!(b1.total_minor_units, 200_000);
    assert!(!b1.reverse_charge);

    // Enable GST registration (Odisha 21, 18% inclusive)
    supplier.gst_registered = true;
    supplier.supplier_gstin = Some("21ABCDE1234F1Z5".to_string());
    supplier.validate_and_normalize().expect("valid supplier");

    // 2. Intra-state Odisha (21) -> CGST + SGST == total_tax, taxable + cgst + sgst == 200_000
    let b2 = compute_invoice_tax_breakdown(200_000, "INR", &supplier, Some("IN"), Some("21"), None)
        .expect("intra-state");
    assert_eq!(b2.document_kind, InvoiceDocumentKind::TaxInvoice);
    assert_eq!(b2.tax_mode, InvoiceTaxMode::IntraStateCgstSgst);
    assert_eq!(b2.place_of_supply, "21");
    assert_eq!(b2.igst_minor_units, 0);
    assert_eq!(b2.cgst_minor_units, b2.sgst_minor_units);
    assert_eq!(
        b2.taxable_minor_units + b2.cgst_minor_units + b2.sgst_minor_units,
        200_000
    );
    assert_eq!(b2.total_minor_units, 200_000);
    assert!(!b2.reverse_charge);

    // 3. Inter-state Karnataka (29 extracted from buyer GSTIN) -> IGST only
    let b3 = compute_invoice_tax_breakdown(
        200_000,
        "INR",
        &supplier,
        Some("IN"),
        Some("21"),
        Some("29ABCDE1234F1Z5"),
    )
    .expect("inter-state");
    assert_eq!(b3.document_kind, InvoiceDocumentKind::TaxInvoice);
    assert_eq!(b3.tax_mode, InvoiceTaxMode::InterStateIgst);
    assert_eq!(b3.place_of_supply, "29");
    assert_eq!(b3.cgst_minor_units, 0);
    assert_eq!(b3.sgst_minor_units, 0);
    assert!(b3.igst_minor_units > 0);
    assert_eq!(b3.taxable_minor_units + b3.igst_minor_units, 200_000);
    assert_eq!(b3.total_minor_units, 200_000);

    // 4. International USD Dodo MoR -> ExportReceipt, zero tax
    let b4 = compute_invoice_tax_breakdown(2_500, "USD", &supplier, Some("US"), None, None)
        .expect("export receipt");
    assert_eq!(b4.document_kind, InvoiceDocumentKind::ExportReceipt);
    assert_eq!(b4.tax_mode, InvoiceTaxMode::ZeroRatedExportMor);
    assert_eq!(b4.taxable_minor_units, 2_500);
    assert_eq!(
        b4.cgst_minor_units + b4.sgst_minor_units + b4.igst_minor_units,
        0
    );
    assert_eq!(b4.total_minor_units, 2_500);
}
