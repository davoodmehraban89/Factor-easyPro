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


/// Per-line tax allocation calculated from already resolved, trusted rate snapshots.
/// Rule selection and persistence are deliberately outside this pure arithmetic API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxedInvoiceAmounts {
    pub amounts: InvoiceAmounts,
    pub line_tax_rial: Vec<i64>,
}

/// Allocate VAT by rate group after document discounts. Round each group's
/// exact tax once, half-up, then distribute residual whole rials by descending
/// fractional remainder and original line position. All calculations are integer.
/// This is an arithmetic policy, not a statutory tax rule selection API.
pub fn calculate_invoice_by_tax_rates(
    lines: &[InvoiceLineInput],
    discount: i64,
    rates_bps: &[i32],
) -> Result<TaxedInvoiceAmounts, DomainError> {
    if lines.len() != rates_bps.len() || rates_bps.iter().any(|r| !(0..=10_000).contains(r)) {
        return Err(DomainError::InvalidAmount);
    }
    let mut amounts = calculate_invoice(lines, discount, 0)?;
    let mut groups = std::collections::BTreeMap::<i32, Vec<usize>>::new();
    for (index, rate) in rates_bps.iter().copied().enumerate() {
        groups.entry(rate).or_default().push(index);
    }
    let mut line_tax_rial = vec![0; lines.len()];
    let mut total_tax = 0;
    for (rate, indices) in groups {
        let mut exact_total = 0_i128;
        let mut allocated = 0_i64;
        let mut remainders = Vec::with_capacity(indices.len());
        for index in indices {
            let exact = i128::from(amounts.lines[index].net_rial) * i128::from(rate);
            exact_total += exact;
            let floor = i64::try_from(exact / 10_000).map_err(|_| DomainError::AmountOverflow)?;
            line_tax_rial[index] = floor;
            allocated = add_amount(allocated, floor)?;
            remainders.push((exact % 10_000, index));
        }
        let group_tax = rounded_ratio(exact_total, 10_000)?;
        let remainder = usize::try_from(group_tax - allocated).map_err(|_| DomainError::AmountOverflow)?;
        if remainder > remainders.len() {
            return Err(DomainError::AmountOverflow);
        }
        remainders.sort_by(|(left, li), (right, ri)| right.cmp(left).then_with(|| li.cmp(ri)));
        for (_, index) in remainders.into_iter().take(remainder) {
            line_tax_rial[index] = add_amount(line_tax_rial[index], 1)?;
        }
        total_tax = add_amount(total_tax, group_tax)?;
    }
    amounts.vat_rial = total_tax;
    amounts.total_rial = add_amount(amounts.net_rial, total_tax)?;
    Ok(TaxedInvoiceAmounts { amounts, line_tax_rial })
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

    fn priced(price: i64) -> InvoiceLineInput {
        InvoiceLineInput { quantity_milli: 1000, unit_price_rial: price, discount_rial: 0 }
    }

    #[test]
    fn mixed_taxable_and_exempt_lines_allocate_discount_before_tax() {
        let out = calculate_invoice_by_tax_rates(&[priced(100_000), priced(30_000)], 13_000, &[1000, 0]).unwrap();
        assert_eq!(out.amounts.lines.iter().map(|l| l.net_rial).collect::<Vec<_>>(), vec![90_000, 27_000]);
        assert_eq!(out.line_tax_rial, vec![9_000, 0]);
        assert_eq!(out.amounts.vat_rial, 9_000);
        assert_eq!(out.amounts.total_rial, 126_000);
    }

    #[test]
    fn tax_rounds_once_per_rate_group_and_allocates_ties_by_line_position() {
        let out = calculate_invoice_by_tax_rates(&[priced(5), priced(5), priced(5), priced(5)], 0, &[1000, 1000, 2000, 0]).unwrap();
        assert_eq!(out.line_tax_rial, vec![1, 0, 1, 0]);
        assert_eq!(out.amounts.vat_rial, 2);
        assert_eq!(out.amounts.total_rial, 22);
    }

    #[test]
    fn rate_vector_requires_one_valid_rate_for_every_line() {
        assert!(calculate_invoice_by_tax_rates(&[priced(100)], 0, &[]).is_err());
        assert!(calculate_invoice_by_tax_rates(&[priced(100)], 0, &[1000, 0]).is_err());
        assert!(calculate_invoice_by_tax_rates(&[priced(100)], 0, &[-1]).is_err());
        assert!(calculate_invoice_by_tax_rates(&[priced(100)], 0, &[10001]).is_err());
        assert!(calculate_invoice_by_tax_rates(&[priced(MAX_SAFE_INTEGER)], 0, &[10000]).is_err());
        let out = calculate_invoice_by_tax_rates(&[priced(100)], 0, &[0]).unwrap();
        assert_eq!(out.line_tax_rial, vec![0]);
        assert_eq!(out.amounts.total_rial, 100);
    }

    #[test]
    fn fully_discounted_and_zero_rate_lines_never_create_tax() {
        let out = calculate_invoice_by_tax_rates(&[priced(10), priced(20)], 30, &[1000, 0]).unwrap();
        assert_eq!(out.line_tax_rial, vec![0, 0]);
        assert_eq!(out.amounts.total_rial, 0);
    }
}
