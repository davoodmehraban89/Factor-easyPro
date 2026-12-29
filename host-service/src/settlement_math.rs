//! Pure allocated settlement arithmetic. Initial TDD scaffold: implementation pending.
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocation {
    pub source_id: Uuid,
    pub original_rial: i64,
    pub previously_settled_rial: i64,
    pub requested_rial: i64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementAmounts {
    pub total_rial: i64,
    pub remaining_rial: Vec<i64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementMathError {
    InvalidCount,
    InvalidAmount,
    InvalidSourceBalance,
    DuplicateSource,
    OverAllocation,
    AmountOverflow,
}
pub fn calculate_settlement(_allocations: &[Allocation]) -> Result<SettlementAmounts, SettlementMathError> {
    // Intentionally incomplete until the tests are observed failing.
    Err(SettlementMathError::InvalidCount)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::MAX_SAFE_INTEGER;

    fn line(id: u128, original: i64, previous: i64, requested: i64) -> Allocation {
        Allocation { source_id: Uuid::from_u128(id), original_rial: original, previously_settled_rial: previous, requested_rial: requested }
    }
    #[test]
    fn partial_and_full_sources_preserve_exact_remaining_in_input_order() {
        let got = calculate_settlement(&[line(2, 1_000_000, 100_000, 300_000), line(1, 200_000, 50_000, 150_000)]).unwrap();
        assert_eq!(got, SettlementAmounts { total_rial: 450_000, remaining_rial: vec![600_000, 0] });
    }
    #[test]
    fn over_allocation_by_one_rial_is_rejected() {
        assert_eq!(calculate_settlement(&[line(1, 100, 40, 61)]), Err(SettlementMathError::OverAllocation));
    }
    #[test]
    fn same_source_cannot_be_allocated_twice() {
        assert_eq!(calculate_settlement(&[line(1, 100, 0, 40), line(1, 100, 0, 30)]), Err(SettlementMathError::DuplicateSource));
    }
    #[test]
    fn prior_settlement_cannot_exceed_face_amount_or_be_negative() {
        for previous in [-1, 101] {
            assert_eq!(calculate_settlement(&[line(1, 100, previous, 1)]), Err(SettlementMathError::InvalidSourceBalance));
        }
    }
    #[test]
    fn zero_negative_or_unsafe_requested_amount_is_rejected() {
        for amount in [0, -1, MAX_SAFE_INTEGER + 1] {
            assert_eq!(calculate_settlement(&[line(1, 100, 0, amount)]), Err(SettlementMathError::InvalidAmount));
        }
    }
    #[test]
    fn zero_negative_or_unsafe_face_amount_is_rejected() {
        for amount in [0, -1, MAX_SAFE_INTEGER + 1] {
            assert_eq!(calculate_settlement(&[line(1, amount, 0, 1)]), Err(SettlementMathError::InvalidSourceBalance));
        }
    }
    #[test]
    fn total_cannot_exceed_safe_integer_even_when_individual_allocations_are_valid() {
        assert_eq!(calculate_settlement(&[line(1, MAX_SAFE_INTEGER, 0, MAX_SAFE_INTEGER), line(2, 1, 0, 1)]), Err(SettlementMathError::AmountOverflow));
    }
    #[test]
    fn empty_or_oversized_requests_are_rejected() {
        assert_eq!(calculate_settlement(&[]), Err(SettlementMathError::InvalidCount));
        let oversized: Vec<_> = (1..=251).map(|id| line(id, 1, 0, 1)).collect();
        assert_eq!(calculate_settlement(&oversized), Err(SettlementMathError::InvalidCount));
    }
}
