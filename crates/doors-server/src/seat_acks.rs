//! Per-room record of which admission tokens already filled a reservation seat.
//!
//! The room sends `member_connected` the first time it seats a `jti`, and never
//! again for that `jti` in this room. The host-wide anti-replay store
//! (`auth::OpenAdmissionStore`) does not decide this: it marks a token used
//! during the handshake, before room-side refusals (raid gates, party cap, full,
//! draining), so its `Accepted` / `Reclaim` result says nothing about whether
//! this room ever seated the player. Keeping the decision here means a new
//! refusal anywhere in the join path cannot swallow a seat ack.

use std::collections::HashMap;

/// Prune expired entries once per this many inserts.
const PRUNE_EVERY: u32 = 64;

#[derive(Debug, Default)]
pub struct SeatAckLedger {
    /// `jti` -> token `exp` (epoch seconds).
    acked: HashMap<String, u64>,
    inserts: u32,
}

impl SeatAckLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// True the first time this room seats `jti` (send `member_connected`);
    /// false after that (reconnect, other tab, retry). An expired entry is
    /// forgotten, but an expired token cannot pass the handshake anyway.
    pub fn first_seat(&mut self, jti: &str, exp: u64, now_sec: u64) -> bool {
        self.inserts = self.inserts.wrapping_add(1);
        if self.inserts.is_multiple_of(PRUNE_EVERY) {
            self.acked.retain(|_, e| *e >= now_sec);
        }
        match self.acked.get_mut(jti) {
            Some(e) => {
                *e = (*e).max(exp);
                false
            }
            None => {
                self.acked.insert(jti.to_owned(), exp);
                true
            }
        }
    }

    pub fn len(&self) -> usize {
        self.acked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.acked.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acks_each_jti_once_and_prunes_expired() {
        let mut ledger = SeatAckLedger::new();
        assert!(ledger.first_seat("a", 100, 10));
        assert!(!ledger.first_seat("a", 100, 10));
        assert!(ledger.first_seat("b", 100, 10));
        // Past expiry, a prune pass drops both.
        for i in 0..PRUNE_EVERY {
            ledger.first_seat(&format!("x{i}"), 50, 200);
        }
        assert!(ledger.len() <= PRUNE_EVERY as usize);
        assert!(!ledger.acked.contains_key("a"));
    }
}
