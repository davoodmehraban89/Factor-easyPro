//! Server-side monetary calculation for invoices. All amounts are integer IRR.
use crate::domain::{amount_rial, allocate_discount, DomainError, MAX_SAFE_INTEGER};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InvoiceLineInput {
    pub quantity_milli: i64,
    pub unit_price_rial: i64,
    pub discount_rial: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineAmounts {
    pub gross_rial: i64,
    pub after_line_discount_rial: i64,
    pub net_rial: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvoiceAmounts {
    pub lines: Vec<LineAmounts>,
    pub subtotal_rial: i64,
    pub net_rial: i64,
    pub vat_rial: i64,
    pub total_rial: i64,
}

pub(crate) fn add_amount(a: i64, b: i64) -> Result<i64, DomainError> {
    amount_rial(a.checked_add(b).ok_or(DomainError::AmountOverflow)?)
}

fn rounded_ratio(n: i128, d: i128) -> Result<i64, DomainError> {
    let v = i64::try_from((n + d / 2) / d).map_err(|_| DomainError::AmountOverflow)?;
    amount_rial(v)
}

/// Half-up rounding of each gross line to IRR, then line discount, then
/// largest-remainder document discount, then one document-level VAT rounding.
/// Rate is an explicitly supplied snapshot in basis points, not a legal rate lookup.
pub fn calculate_invoice(lines: &[InvoiceLineInput], discount: i64, vat_bps: i32) -> Result<InvoiceAmounts, DomainError> {
    if lines.is_empty() || lines.len() > 250 || !(0..=10_000).contains(&vat_bps) {
        return Err(DomainError::InvalidAmount);
    }
    let mut subtotal = 0;
    let mut results = Vec::with_capacity(lines.len());
    for line in lines {
        if !(1..=MAX_SAFE_INTEGER).contains(&line.quantity_milli) {
            return Err(DomainError::InvalidQuantity);
        }
        amount_rial(line.unit_price_rial)?;
        amount_rial(line.discount_rial)?;
        let gross = rounded_ratio(i128::from(line.quantity_milli) * i128::from(line.unit_price_rial), 1000)?;
        if line.discount_rial > gross { return Err(DomainError::InvalidDiscount); }
        let after = gross - line.discount_rial;
        subtotal = add_amount(subtotal, after)?;
        results.push(LineAmounts { gross_rial: gross, after_line_discount_rial: after, net_rial: 0 });
    }
    let net_lines = allocate_discount(&results.iter().map(|l| l.after_line_discount_rial).collect::<Vec<_>>(), discount)?;
    for (line, net) in results.iter_mut().zip(net_lines) { line.net_rial = net; }
    let net = subtotal - discount;
    let vat = rounded_ratio(i128::from(net) * i128::from(vat_bps), 10_000)?;
    let total = add_amount(net, vat)?;
    Ok(InvoiceAmounts { lines: results, subtotal_rial: subtotal, net_rial: net, vat_rial: vat, total_rial: total })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractional_quantity_discount_and_vat_are_exact() {
        let lines = [
            InvoiceLineInput { quantity_milli:1500, unit_price_rial:10001, discount_rial:1 },
            InvoiceLineInput { quantity_milli:2000, unit_price_rial:10000, discount_rial:0 },
        ];
        let totals = calculate_invoice(&lines, 5001, 1000).unwrap();
        assert_eq!(totals.lines[0].gross_rial,15002);
        assert_eq!(totals.subtotal_rial,35001);
        assert_eq!(totals.net_rial,30000);
        assert_eq!(totals.vat_rial,3000);
        assert_eq!(totals.total_rial,33000);
        assert_eq!(totals.lines.iter().map(|l|l.net_rial).sum::<i64>(),30000);
    }
    #[test]
    fn rejects_excess_discount_rate_and_overflow() {
        let line = InvoiceLineInput{quantity_milli:1000,unit_price_rial:100,discount_rial:0};
        assert!(calculate_invoice(std::slice::from_ref(&line),101,0).is_err());
        assert!(calculate_invoice(std::slice::from_ref(&line),0,10001).is_err());
        assert!(calculate_invoice(&[InvoiceLineInput{quantity_milli:2000,unit_price_rial:MAX_SAFE_INTEGER,discount_rial:0}],0,0).is_err());
    }
}
