//! Pure domain state machine for the narrow incoming-cheque lifecycle.
//!
//! This module deliberately has no persistence, journal, HTTP or treasury side effects.
//! A later transactional adapter must append events and post financial effects atomically.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncomingChequeState {
    Received,
    Deposited,
    Cleared,
    Bounced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncomingChequeEvent {
    Deposit,
    Clear,
    Bounce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidChequeTransition {
    pub from: IncomingChequeState,
    pub event: IncomingChequeEvent,
}

impl fmt::Display for InvalidChequeTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid incoming cheque transition: {:?} -> {:?}", self.from, self.event)
    }
}

impl std::error::Error for InvalidChequeTransition {}

/// Apply one event to a derived state. Only the spec-approved forward transitions are valid.
pub fn transition(
    from: IncomingChequeState,
    event: IncomingChequeEvent,
) -> Result<IncomingChequeState, InvalidChequeTransition> {
    match (from, event) {
        (IncomingChequeState::Received, IncomingChequeEvent::Deposit) => {
            Ok(IncomingChequeState::Deposited)
        }
        (IncomingChequeState::Deposited, IncomingChequeEvent::Clear) => {
            Ok(IncomingChequeState::Cleared)
        }
        (IncomingChequeState::Deposited, IncomingChequeEvent::Bounce) => {
            Ok(IncomingChequeState::Bounced)
        }
        _ => Err(InvalidChequeTransition { from, event }),
    }
}

/// Derive the current state from an append-only event sequence; an empty log is Received.
pub fn state_after(
    events: impl IntoIterator<Item = IncomingChequeEvent>,
) -> Result<IncomingChequeState, InvalidChequeTransition> {
    events.into_iter().try_fold(IncomingChequeState::Received, transition)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_the_three_forward_transitions() {
        assert_eq!(
            transition(IncomingChequeState::Received, IncomingChequeEvent::Deposit),
            Ok(IncomingChequeState::Deposited)
        );
        assert_eq!(
            transition(IncomingChequeState::Deposited, IncomingChequeEvent::Clear),
            Ok(IncomingChequeState::Cleared)
        );
        assert_eq!(
            transition(IncomingChequeState::Deposited, IncomingChequeEvent::Bounce),
            Ok(IncomingChequeState::Bounced)
        );
    }

    #[test]
    fn derives_state_deterministically_from_append_only_events() {
        assert_eq!(state_after([]), Ok(IncomingChequeState::Received));
        assert_eq!(
            state_after([IncomingChequeEvent::Deposit, IncomingChequeEvent::Clear]),
            Ok(IncomingChequeState::Cleared)
        );
        assert_eq!(
            state_after([IncomingChequeEvent::Deposit, IncomingChequeEvent::Bounce]),
            Ok(IncomingChequeState::Bounced)
        );
    }

    #[test]
    fn rejects_skips_repeats_and_terminal_transitions() {
        let invalid = [
            (IncomingChequeState::Received, IncomingChequeEvent::Clear),
            (IncomingChequeState::Received, IncomingChequeEvent::Bounce),
            (IncomingChequeState::Deposited, IncomingChequeEvent::Deposit),
            (IncomingChequeState::Cleared, IncomingChequeEvent::Deposit),
            (IncomingChequeState::Cleared, IncomingChequeEvent::Clear),
            (IncomingChequeState::Cleared, IncomingChequeEvent::Bounce),
            (IncomingChequeState::Bounced, IncomingChequeEvent::Deposit),
            (IncomingChequeState::Bounced, IncomingChequeEvent::Clear),
            (IncomingChequeState::Bounced, IncomingChequeEvent::Bounce),
        ];
        for (from, event) in invalid {
            let error = transition(from, event).unwrap_err();
            assert_eq!(error.from, from);
            assert_eq!(error.event, event);
        }
    }

    #[test]
    fn replay_rejects_invalid_event_sequences() {
        assert!(state_after([IncomingChequeEvent::Clear]).is_err());
        assert!(state_after([
            IncomingChequeEvent::Deposit,
            IncomingChequeEvent::Clear,
            IncomingChequeEvent::Bounce,
        ]).is_err());
    }
}
