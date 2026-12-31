//! Pure incoming-cheque lifecycle contract. Not a posting or authorization API.
use crate::domain::MAX_SAFE_INTEGER;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State { New, Held, Deposited, Cleared, Bounced }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action { Receive, Deposit, Clear, Bounce }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRole { Receivable, ChequesHeld, ChequesInCollection, Bank }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocationEffect { Reserve, Retain, Finalize, Release }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub next: State,
    pub debit: AccountRole,
    pub credit: AccountRole,
    pub amount_rial: i64,
    pub allocation: AllocationEffect,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidAmount,
    InvalidTransition,
    InvalidAllocationCount,
    DuplicateSource,
    OverAllocation,
    AllocationTotalMismatch,
    AmountOverflow,
}

/// Roles must be resolved from immutable historical account snapshots by a future
/// transactional caller. Reserve/finalize/release must share the cash settlement
/// source lock; this function alone cannot enforce that invariant.
pub fn plan(state: State, action: Action, amount_rial: i64) -> Result<Transition, Error> {
    use AccountRole::*;
    use AllocationEffect::*;
    if !(1..=MAX_SAFE_INTEGER).contains(&amount_rial) {
        return Err(Error::InvalidAmount);
    }
    let (next, debit, credit, allocation) = match (state, action) {
        (State::New, Action::Receive) => (State::Held, ChequesHeld, Receivable, Reserve),
        (State::Held, Action::Deposit) => (State::Deposited, ChequesInCollection, ChequesHeld, Retain),
        (State::Deposited, Action::Clear) => (State::Cleared, Bank, ChequesInCollection, Finalize),
        (State::Held, Action::Bounce) => (State::Bounced, Receivable, ChequesHeld, Release),
        (State::Deposited, Action::Bounce) => (State::Bounced, Receivable, ChequesInCollection, Release),
        _ => return Err(Error::InvalidTransition),
    };
    Ok(Transition { next, debit, credit, amount_rial, allocation })
}

/// Amounts already consumed on one original invoice/receipt source.
/// cash_settled_rial is direct cash; cheque_reserved_rial is held/in collection;
/// cheque_cleared_rial is cleared cheques. These three buckets share one face cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceAllocation {
    pub source_id: Uuid,
    pub face_rial: i64,
    pub cash_settled_rial: i64,
    pub cheque_reserved_rial: i64,
    pub cheque_cleared_rial: i64,
    pub requested_rial: i64,
}

/// Checks an incoming cheque's allocation set before any posting is attempted.
/// The database transaction must repeat these checks while locking source rows in
/// deterministic order and must serialize cash and cheque writers on those rows.
pub fn validate_allocations(
    cheque_total_rial: i64,
    allocations: &[SourceAllocation],
) -> Result<i64, Error> {
    if !(1..=MAX_SAFE_INTEGER).contains(&cheque_total_rial) {
        return Err(Error::InvalidAmount);
    }
    if !(1..=250).contains(&allocations.len()) {
        return Err(Error::InvalidAllocationCount);
    }
    let mut seen = BTreeSet::new();
    let mut total = 0_i64;
    for allocation in allocations {
        if !seen.insert(allocation.source_id) {
            return Err(Error::DuplicateSource);
        }
        if !(1..=MAX_SAFE_INTEGER).contains(&allocation.requested_rial) {
            return Err(Error::InvalidAmount);
        }
        let available = available_capacity(
            allocation.face_rial,
            allocation.cash_settled_rial,
            allocation.cheque_reserved_rial,
            allocation.cheque_cleared_rial,
        )?;
        if allocation.requested_rial > available {
            return Err(Error::OverAllocation);
        }
        total = total.checked_add(allocation.requested_rial).ok_or(Error::AmountOverflow)?;
    }
    if total != cheque_total_rial {
        return Err(Error::AllocationTotalMismatch);
    }
    Ok(total)
}

/// Capacity remaining on one original receivable. Cleared cheques remain settled;
/// bounced cheques must be removed from reserved by an atomic state transition.
pub fn available_capacity(
    face: i64,
    cash: i64,
    reserved: i64,
    cleared: i64,
) -> Result<i64, Error> {
    if !(1..=MAX_SAFE_INTEGER).contains(&face)
        || [cash, reserved, cleared].iter().any(|&v| v < 0 || v > face)
    {
        return Err(Error::InvalidAmount);
    }
    face.checked_sub(cash)
        .and_then(|v| v.checked_sub(reserved))
        .and_then(|v| v.checked_sub(cleared))
        .filter(|&v| v >= 0)
        .ok_or(Error::OverAllocation)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhaustive_transition_matrix() {
        use Action::*;
        use State::*;
        for state in [New,Held,Deposited,Cleared,Bounced] {
            for action in [Receive,Deposit,Clear,Bounce] {
                let allowed = matches!((state,action),
                    (New,Receive)|(Held,Deposit)|(Held,Bounce)|(Deposited,Clear)|(Deposited,Bounce));
                assert_eq!(plan(state,action,100).is_ok(),allowed);
            }
        }
    }
    #[test]
    fn clearance_and_bounce_have_distinct_effects() {
        use AccountRole::*;
        use AllocationEffect::*;
        let receive=plan(State::New,Action::Receive,100).unwrap();
        assert_eq!((receive.debit,receive.credit,receive.allocation),(ChequesHeld,Receivable,Reserve));
        let deposit=plan(receive.next,Action::Deposit,100).unwrap();
        assert_eq!((deposit.debit,deposit.credit,deposit.allocation),(ChequesInCollection,ChequesHeld,Retain));
        let clear=plan(deposit.next,Action::Clear,100).unwrap();
        assert_eq!((clear.debit,clear.credit,clear.allocation),(Bank,ChequesInCollection,Finalize));
        for (state,credit) in [(State::Held,ChequesHeld),(State::Deposited,ChequesInCollection)] {
            let bounce=plan(state,Action::Bounce,100).unwrap();
            assert_eq!((bounce.debit,bounce.credit,bounce.allocation,bounce.amount_rial),(Receivable,credit,Release,100));
        }
    }
    #[test]
    fn amount_boundaries() {
        for amount in [i64::MIN,-1,0,MAX_SAFE_INTEGER+1,i64::MAX] {
            assert_eq!(plan(State::New,Action::Receive,amount),Err(Error::InvalidAmount));
        }
        assert!(plan(State::New,Action::Receive,MAX_SAFE_INTEGER).is_ok());
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    #[test]
    fn cash_and_cheques_share_capacity() {
        assert_eq!(available_capacity(100,40,30,0),Ok(30));
        assert_eq!(available_capacity(100,40,0,30),Ok(30));
        assert_eq!(available_capacity(100,40,0,0),Ok(60));
        assert_eq!(available_capacity(100,40,30,31),Err(Error::OverAllocation));
    }
    #[test]
    fn capacity_boundaries() {
        assert_eq!(available_capacity(MAX_SAFE_INTEGER,MAX_SAFE_INTEGER,0,0),Ok(0));
        assert_eq!(available_capacity(MAX_SAFE_INTEGER,MAX_SAFE_INTEGER,MAX_SAFE_INTEGER,0),Err(Error::OverAllocation));
        assert_eq!(available_capacity(100,-1,0,0),Err(Error::InvalidAmount));
        assert_eq!(available_capacity(0,0,0,0),Err(Error::InvalidAmount));
    }
    #[test]
    fn multiple_invoice_allocations_must_match_cheque_face() {
        let allocations = [
            SourceAllocation{source_id:Uuid::from_u128(1),face_rial:100,cash_settled_rial:20,cheque_reserved_rial:0,cheque_cleared_rial:0,requested_rial:50},
            SourceAllocation{source_id:Uuid::from_u128(2),face_rial:80,cash_settled_rial:0,cheque_reserved_rial:10,cheque_cleared_rial:0,requested_rial:30},
        ];
        assert_eq!(validate_allocations(80,&allocations),Ok(80));
        assert_eq!(validate_allocations(79,&allocations),Err(Error::AllocationTotalMismatch));
    }
    #[test]
    fn duplicate_source_is_rejected() {
        let a=SourceAllocation{source_id:Uuid::from_u128(1),face_rial:100,cash_settled_rial:0,cheque_reserved_rial:0,cheque_cleared_rial:0,requested_rial:20};
        assert_eq!(validate_allocations(40,&[a,a]),Err(Error::DuplicateSource));
    }
    #[test]
    fn all_consumption_buckets_count_against_the_same_face() {
        let a=SourceAllocation{source_id:Uuid::from_u128(1),face_rial:100,cash_settled_rial:40,cheque_reserved_rial:30,cheque_cleared_rial:20,requested_rial:11};
        assert_eq!(validate_allocations(11,&[a]),Err(Error::OverAllocation));
    }
    #[test]
    fn allocation_amount_and_count_boundaries_are_rejected() {
        let a=SourceAllocation{source_id:Uuid::from_u128(1),face_rial:100,cash_settled_rial:0,cheque_reserved_rial:0,cheque_cleared_rial:0,requested_rial:0};
        assert_eq!(validate_allocations(0,&[a]),Err(Error::InvalidAmount));
        assert_eq!(validate_allocations(1,&[]),Err(Error::InvalidAllocationCount));
        let too_many=vec![SourceAllocation{requested_rial:1,..a};251];
        assert_eq!(validate_allocations(251,&too_many),Err(Error::InvalidAllocationCount));
    }
    #[test]
    fn capacity_matches_exhaustive_integer_model() {
        for face in 1_i64..=25 {
            for cash in 0_i64..=face {
                for reserved in 0_i64..=face {
                    for cleared in 0_i64..=face {
                        let consumed = cash + reserved + cleared;
                        let expected = if consumed <= face {
                            Ok(face - consumed)
                        } else {
                            Err(Error::OverAllocation)
                        };
                        assert_eq!(available_capacity(face,cash,reserved,cleared),expected,
                            "face={face}, cash={cash}, reserved={reserved}, cleared={cleared}");
                    }
                }
            }
        }
    }

    #[test]
    fn maximum_supported_allocation_count_is_accepted() {
        let allocations=(1_u128..=250).map(|id|SourceAllocation{
            source_id:Uuid::from_u128(id),
            face_rial:10,
            cash_settled_rial:0,
            cheque_reserved_rial:0,
            cheque_cleared_rial:0,
            requested_rial:1,
        }).collect::<Vec<_>>();
        assert_eq!(validate_allocations(250,&allocations),Ok(250));
    }

}
