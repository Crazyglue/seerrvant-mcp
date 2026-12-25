//! Limiting password sign-in tries. Seerr puts no limit on its own, and this
//! form is public, so the limit lives here. It is kept in memory: restarting
//! the container resets it, and nothing is written down.
//!
//! The IP address is deliberately not used. Behind a reverse proxy every
//! request comes from the proxy, and the real address sits in a header that
//! anyone can forge unless the server is told which proxy to trust, which
//! would mean another setting. The email address is the only key, and even
//! that is stored only as a hash.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

/// A try that has been counted. Handing it back removes exactly this one,
/// never another's. Dropping it without handing it back — for example when
/// the request is dropped midway — leaves the try counted.
pub struct Take(u64);

struct Try {
    id: u64,
    key: [u8; 32],
    at: Instant,
}

#[derive(Default)]
struct State {
    next_id: u64,
    /// Every counted try, in the order they were taken. Pruned to the window
    /// on every take, so it never grows past the total limit.
    tries: Vec<Try>,
}

pub struct Attempts {
    per_address: usize,
    total: usize,
    window: Duration,
    state: Mutex<State>,
}

impl Attempts {
    pub fn new(per_address: usize, total: usize, window: Duration) -> Self {
        Self {
            per_address,
            total,
            window,
            state: Mutex::new(State::default()),
        }
    }

    /// Counts one try for `email`, or returns `None` when either limit is
    /// reached. Checking and counting happen under one lock, so guesses
    /// arriving at the same time can't each see room and all get through.
    pub fn take(&self, email: &str) -> Option<Take> {
        let key = key(email);
        let mut state = self.state.lock().unwrap();
        state.tries.retain(|t| t.at.elapsed() < self.window);
        let address_tries = state.tries.iter().filter(|t| t.key == key).count();
        if address_tries >= self.per_address || state.tries.len() >= self.total {
            return None;
        }
        state.next_id += 1;
        let id = state.next_id;
        state.tries.push(Try {
            id,
            key,
            at: Instant::now(),
        });
        Some(Take(id))
    }

    /// Gives one try back, removing only the one `take` handed out. Used on
    /// success and on failures that aren't a wrong password; a wrong
    /// password keeps its try counted.
    pub fn give_back(&self, take: Take) {
        let mut state = self.state.lock().unwrap();
        state.tries.retain(|t| t.id != take.0);
    }
}

/// The address lowercased, because Seerr ignores case and a change of case
/// must not give extra tries. It is hashed, so the address itself is never
/// stored.
fn key(email: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(email.to_lowercase().as_bytes());
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempts(per: usize, total: usize) -> Attempts {
        Attempts::new(per, total, Duration::from_secs(900))
    }

    #[test]
    fn the_per_address_limit_holds() {
        let attempts = attempts(2, 10);
        assert!(attempts.take("sam@example.com").is_some());
        assert!(attempts.take("sam@example.com").is_some());
        assert!(attempts.take("sam@example.com").is_none());
        // Another address still has its own room.
        assert!(attempts.take("pat@example.com").is_some());
    }

    #[test]
    fn the_total_limit_holds_across_addresses() {
        let attempts = attempts(5, 3);
        for email in ["a@example.com", "b@example.com", "c@example.com"] {
            assert!(attempts.take(email).is_some(), "{email}");
        }
        assert!(attempts.take("d@example.com").is_none());
    }

    #[test]
    fn case_does_not_give_extra_tries() {
        let attempts = attempts(2, 50);
        assert!(attempts.take("Sam@Example.com").is_some());
        assert!(attempts.take("sam@example.COM").is_some());
        // The same address in yet another case is already at the limit.
        assert!(attempts.take("SAM@EXAMPLE.COM").is_none());
    }

    #[test]
    fn giving_back_removes_only_that_try() {
        let attempts = attempts(2, 50);
        let first = attempts.take("sam@example.com").expect("a try");
        assert!(attempts.take("sam@example.com").is_some());
        attempts.give_back(first);
        // Only the one try came back, so exactly one room is left.
        assert!(attempts.take("sam@example.com").is_some());
        assert!(attempts.take("sam@example.com").is_none());
    }

    #[test]
    fn giving_one_address_back_leaves_another_alone() {
        let attempts = attempts(1, 50);
        let sam = attempts.take("sam@example.com").expect("a try");
        let pat = attempts.take("pat@example.com").expect("a try");
        attempts.give_back(pat);
        // Sam's try is still counted, so Sam is at the limit...
        assert!(attempts.take("sam@example.com").is_none());
        // ...but Pat gave its try back, so Pat has room again.
        assert!(attempts.take("pat@example.com").is_some());
        let _ = sam;
    }

    #[test]
    fn tries_leave_the_window() {
        let attempts = Attempts::new(1, 50, Duration::ZERO);
        assert!(attempts.take("sam@example.com").is_some());
        // The window is zero, so the try has already left it and the room is
        // free again.
        assert!(attempts.take("sam@example.com").is_some());
    }

    #[test]
    fn the_store_stays_within_the_total_limit() {
        let attempts = attempts(50, 4);
        for n in 0..20 {
            let email = format!("user{n}@example.com");
            let _ = attempts.take(&email);
        }
        assert_eq!(attempts.state.lock().unwrap().tries.len(), 4);
    }
}
