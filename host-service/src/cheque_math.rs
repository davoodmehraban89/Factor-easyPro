//! Pure incoming-cheque lifecycle contract. Not a posting or authorization API.
use crate::domain::MAX_SAFE_INTEGER;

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
pub enum Error { InvalidAmount, InvalidTransition }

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

/// Pure capacity check for a proposed allocation; callers must serialize all
/// cash and cheque writers on the same durable source row. No database writes.
pub fn available_capacity(face: i64, cash: i64, reserved: i64, cleared: i64) -> Result<i64, Error> {
    if !(1..=MAX_SAFE_INTEGER).contains(&face) || [cash,reserved,cleared].iter().any(|&v| v < 0 || v > face) {
        return Err(Error::InvalidAmount);
    }
    face.checked_sub(cash)
        .and_then(|v| v.checked_sub(reserved))
        .and_then(|v| v.checked_sub(cleared))
        .filter(|&v| v >= 0)
        .ok_or(Error::InvalidAmount)
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    #[test]
    fn cash_and_cheques_share_capacity() {
        assert_eq!(available_capacity(100,40,30,0),Ok(30));
        assert_eq!(available_capacity(100,40,0,30),Ok(30));
        assert_eq!(available_capacity(100,40,0,0),Ok(60));
        assert_eq!(available_capacity(100,40,61,0),Err(Error::InvalidAmount));
        assert_eq!(available_capacity(100,40,30,31),Err(Error::InvalidAmount));
    }
    #[test]
    fn capacity_boundaries() {
        assert_eq!(available_capacity(MAX_SAFE_INTEGER,MAX_SAFE_INTEGER,0,0),Ok(0));
        assert_eq!(available_capacity(MAX_SAFE_INTEGER,MAX_SAFE_INTEGER,MAX_SAFE_INTEGER,0),Err(Error::InvalidAmount));
        assert_eq!(available_capacity(100,-1,0,0),Err(Error::InvalidAmount));
        assert_eq!(available_capacity(0,0,0,0),Err(Error::InvalidAmount));
    }
}
