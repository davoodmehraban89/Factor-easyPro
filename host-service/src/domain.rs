//! Deterministic retail arithmetic shared by Host domain commands.
//!
//! Monetary values are integer IRR and must remain inside JavaScript's safe
//! integer range while the current Tauri Client still exchanges JSON numbers.
//! Quantities are represented as thousandths of a unit; HTTP commands should
//! transmit quantity_milli as an integer rather than a floating-point number.

pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
pub const QTY_SCALE: i64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainError {
    InvalidAmount,
    AmountOverflow,
    InvalidQuantity,
    InvalidDiscount,
    InsufficientStock,
    InvalidStockBalance,
}

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidAmount => "amount must be a non-negative safe integer IRR value",
            Self::AmountOverflow => "amount or inventory total exceeds the safe integer range",
            Self::InvalidQuantity => "quantity must be positive and have at most three decimal places",
            Self::InvalidDiscount => "discount must be a non-negative amount no greater than the line total",
            Self::InsufficientStock => "insufficient stock for the requested issue",
            Self::InvalidStockBalance => "inventory balance is invalid",
        };
        f.write_str(message)
    }
}

impl std::error::Error for DomainError {}

pub fn amount_rial(value: i64) -> Result<i64, DomainError> {
    if !(0..=MAX_SAFE_INTEGER).contains(&value) {
        return Err(DomainError::InvalidAmount);
    }
    Ok(value)
}

pub fn positive_amount_rial(value: i64) -> Result<i64, DomainError> {
    let value = amount_rial(value)?;
    if value == 0 {
        return Err(DomainError::InvalidAmount);
    }
    Ok(value)
}

/// Parse a legacy decimal quantity exactly, without binary floating-point.
/// The API contract should use integer quantity_milli; this parser is useful
/// for validating/importing the existing IndexedDB decimal representation.
pub fn qty_units_from_decimal(value: &str) -> Result<i64, DomainError> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') || value.starts_with('+') {
        return Err(DomainError::InvalidQuantity);
    }

    let mut parts = value.split('.');
    let whole = parts.next().unwrap_or_default();
    let fraction = parts.next();
    if parts.next().is_some() || (whole.is_empty() && fraction.is_none()) {
        return Err(DomainError::InvalidQuantity);
    }

    let whole_value = if whole.is_empty() {
        0_i64
    } else if whole.bytes().all(|b| b.is_ascii_digit()) {
        whole.parse::<i64>().map_err(|_| DomainError::InvalidQuantity)?
    } else {
        return Err(DomainError::InvalidQuantity);
    };

    let fraction_value = match fraction {
        None | Some("") => 0_i64,
        Some(digits) if digits.len() <= 3 && digits.bytes().all(|b| b.is_ascii_digit()) => {
            let parsed = digits.parse::<i64>().map_err(|_| DomainError::InvalidQuantity)?;
            parsed * 10_i64.pow((3 - digits.len()) as u32)
        }
        _ => return Err(DomainError::InvalidQuantity),
    };

    let units = whole_value
        .checked_mul(QTY_SCALE)
        .and_then(|v| v.checked_add(fraction_value))
        .ok_or(DomainError::InvalidQuantity)?;
    if units <= 0 || units > MAX_SAFE_INTEGER {
        return Err(DomainError::InvalidQuantity);
    }
    Ok(units)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StockBalance {
    pub quantity_units: i64,
    pub value_rial: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StockChange {
    pub balance: StockBalance,
    pub cost_rial: i64,
}

fn safe_add(left: i64, right: i64) -> Result<i64, DomainError> {
    let value = left.checked_add(right).ok_or(DomainError::AmountOverflow)?;
    if value > MAX_SAFE_INTEGER {
        return Err(DomainError::AmountOverflow);
    }
    Ok(value)
}

pub fn receive_stock(
    current: Option<StockBalance>,
    quantity_units: i64,
    total_cost_rial: i64,
) -> Result<StockChange, DomainError> {
    if quantity_units <= 0 || quantity_units > MAX_SAFE_INTEGER {
        return Err(DomainError::InvalidQuantity);
    }
    let cost = amount_rial(total_cost_rial)?;
    let before = current.unwrap_or_default();
    if before.quantity_units < 0
        || before.value_rial < 0
        || before.quantity_units > MAX_SAFE_INTEGER
        || before.value_rial > MAX_SAFE_INTEGER
    {
        return Err(DomainError::InvalidStockBalance);
    }

    Ok(StockChange {
        balance: StockBalance {
            quantity_units: safe_add(before.quantity_units, quantity_units)?,
            value_rial: safe_add(before.value_rial, cost)?,
        },
        cost_rial: cost,
    })
}

pub fn issue_stock(
    current: StockBalance,
    quantity_units: i64,
) -> Result<StockChange, DomainError> {
    if current.quantity_units <= 0
        || current.value_rial < 0
        || current.quantity_units > MAX_SAFE_INTEGER
        || current.value_rial > MAX_SAFE_INTEGER
    {
        return Err(DomainError::InvalidStockBalance);
    }
    if quantity_units <= 0 || quantity_units > current.quantity_units {
        return Err(DomainError::InsufficientStock);
    }

    // Match the existing Client's deterministic weighted-average rule.
    // The final issue consumes the entire remaining value to avoid residue.
    let cost = if quantity_units == current.quantity_units {
        current.value_rial
    } else {
        let numerator = i128::from(current.value_rial) * i128::from(quantity_units)
            + i128::from(current.quantity_units / 2);
        i64::try_from(numerator / i128::from(current.quantity_units))
            .map_err(|_| DomainError::AmountOverflow)?
    };

    Ok(StockChange {
        balance: StockBalance {
            quantity_units: current.quantity_units - quantity_units,
            value_rial: current.value_rial - cost,
        },
        cost_rial: cost,
    })
}

/// Allocate a document-level discount proportionally using integer
/// largest-remainder distribution. Ties are resolved by original line order,
/// matching the existing JavaScript RetailFinanceCore implementation.
pub fn allocate_discount(
    line_totals_rial: &[i64],
    discount_rial: i64,
) -> Result<Vec<i64>, DomainError> {
    let discount = amount_rial(discount_rial)?;
    let mut total = 0_i64;
    for value in line_totals_rial {
        amount_rial(*value)?;
        total = safe_add(total, *value)?;
    }
    if discount > total {
        return Err(DomainError::InvalidDiscount);
    }
    if total == 0 {
        return Ok(vec![0; line_totals_rial.len()]);
    }

    let denominator = i128::from(total);
    let mut reductions = Vec::with_capacity(line_totals_rial.len());
    let mut remainders = Vec::with_capacity(line_totals_rial.len());
    let mut allocated = 0_i64;

    for (index, value) in line_totals_rial.iter().enumerate() {
        let product = i128::from(*value) * i128::from(discount);
        let reduction = i64::try_from(product / denominator)
            .map_err(|_| DomainError::AmountOverflow)?;
        allocated = safe_add(allocated, reduction)?;
        reductions.push(reduction);
        remainders.push((product % denominator, index));
    }

    let mut remaining = discount - allocated;
    remainders.sort_by(|(left_remainder, left_index), (right_remainder, right_index)| {
        right_remainder
            .cmp(left_remainder)
            .then_with(|| left_index.cmp(right_index))
    });

    for (_, index) in remainders {
        if remaining == 0 {
            break;
        }
        if reductions[index] < line_totals_rial[index] {
            reductions[index] += 1;
            remaining -= 1;
        }
    }
    if remaining != 0 {
        return Err(DomainError::InvalidDiscount);
    }

    line_totals_rial
        .iter()
        .zip(reductions)
        .map(|(line, reduction)| line.checked_sub(reduction).ok_or(DomainError::InvalidDiscount))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_amounts_preserve_javascript_safe_integer_boundary() {
        assert_eq!(amount_rial(MAX_SAFE_INTEGER), Ok(MAX_SAFE_INTEGER));
        assert_eq!(amount_rial(MAX_SAFE_INTEGER + 1), Err(DomainError::InvalidAmount));
        assert_eq!(amount_rial(-1), Err(DomainError::InvalidAmount));
        assert_eq!(positive_amount_rial(0), Err(DomainError::InvalidAmount));
    }

    #[test]
    fn legacy_decimal_quantities_are_parsed_exactly() {
        assert_eq!(qty_units_from_decimal("0.125"), Ok(125));
        assert_eq!(qty_units_from_decimal("2.5"), Ok(2_500));
        assert_eq!(qty_units_from_decimal("2"), Ok(2_000));
        assert_eq!(qty_units_from_decimal("0.0001"), Err(DomainError::InvalidQuantity));
        assert_eq!(qty_units_from_decimal("0"), Err(DomainError::InvalidQuantity));
        assert_eq!(qty_units_from_decimal("-1"), Err(DomainError::InvalidQuantity));
    }

    #[test]
    fn discount_uses_integer_largest_remainder_and_preserves_line_order_ties() {
        let result = allocate_discount(&[2, 2, 2, 2, 1], 3).unwrap();
        assert_eq!(result, vec![1, 1, 1, 2, 1]);
        assert_eq!(result.iter().sum::<i64>(), 6);
        for (net, gross) in result.iter().zip([2, 2, 2, 2, 1]) {
            assert!(*net >= 0 && *net <= gross);
        }
    }

    #[test]
    fn weighted_average_handles_large_safe_integer_values() {
        let before = StockBalance {
            quantity_units: 3_000,
            value_rial: MAX_SAFE_INTEGER - 1_000,
        };
        let change = issue_stock(before, 1_000).unwrap();
        assert_eq!(change.balance.quantity_units, 2_000);
        assert_eq!(change.balance.value_rial + change.cost_rial, before.value_rial);
        assert!(change.cost_rial <= MAX_SAFE_INTEGER);
    }

    #[test]
    fn final_stock_issue_consumes_all_remaining_value() {
        let received = receive_stock(None, 2_500, 2_500).unwrap();
        let issued = issue_stock(received.balance, 2_500).unwrap();
        assert_eq!(issued.balance, StockBalance::default());
        assert_eq!(issued.cost_rial, 2_500);
    }

    #[test]
    fn inventory_rejects_negative_or_excessive_issues() {
        let balance = StockBalance {
            quantity_units: 1_000,
            value_rial: 10_000,
        };
        assert_eq!(issue_stock(balance, 1_001), Err(DomainError::InsufficientStock));
        assert_eq!(issue_stock(balance, 0), Err(DomainError::InsufficientStock));
        assert_eq!(
            receive_stock(Some(balance), 1, MAX_SAFE_INTEGER),
            Err(DomainError::AmountOverflow)
        );
    }

    #[test]
    fn discount_cannot_exceed_document_line_total() {
        assert_eq!(
            allocate_discount(&[100, 200], 301),
            Err(DomainError::InvalidDiscount)
        );
    }
}
