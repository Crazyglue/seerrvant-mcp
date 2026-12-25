//! Sign-ins in progress. Held in memory for minutes and never written down.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use super::{random_id, redirect::Client};
use crate::{
    plex::Pin,
    seerr::{Methods, Session},
};

/// Anyone can start a sign-in, so memory use needs a limit.
const MAX_ENTRIES: usize = 10_000;

/// The checked parts of a client's authorization request.
#[derive(Clone)]
pub struct ClientRequest {
    pub redirect_uri: String,
    pub app: Client,
    pub code_challenge: String,
    pub state: Option<String>,
}

#[derive(Clone)]
pub struct SignIn {
    pub client: ClientRequest,
    /// Matches the cookie of the browser that started this sign-in.
    pub browser: String,
    pub form_token: String,
    pub pin: Option<Pin>,
    /// Which methods Seerr offered when this sign-in started. Kept so the
    /// page can be shown again without reading the settings a second time.
    pub methods: Methods,
}

/// What an authorization code can be exchanged for.
pub struct Grant {
    pub client: ClientRequest,
    pub session: Session,
}

pub struct SignIns {
    pending: Expiring<SignIn>,
    codes: Expiring<Grant>,
}

impl SignIns {
    pub fn new(sign_in_ttl: Duration, code_ttl: Duration) -> Self {
        Self {
            pending: Expiring::new(sign_in_ttl),
            codes: Expiring::new(code_ttl),
        }
    }

    pub fn start(&self, sign_in: SignIn) -> String {
        self.pending.insert(sign_in)
    }

    pub fn get(&self, id: &str) -> Option<SignIn> {
        self.pending.with(id, |sign_in| sign_in.clone())
    }

    /// Keeps the pin the sign-in already has and returns the pin it kept,
    /// or `None` if the sign-in has expired.
    pub fn set_pin(&self, id: &str, pin: Pin) -> Option<Pin> {
        self.pending
            .with(id, |sign_in| sign_in.pin.get_or_insert(pin).clone())
    }

    pub fn finish(&self, id: &str) -> Option<SignIn> {
        self.pending.take(id)
    }

    pub fn issue_code(&self, grant: Grant) -> String {
        self.codes.insert(grant)
    }

    /// A code works once, even if the exchange then fails.
    pub fn redeem_code(&self, code: &str) -> Option<Grant> {
        self.codes.take(code)
    }
}

/// Values stored under random IDs until they expire.
struct Expiring<T> {
    ttl: Duration,
    entries: Mutex<HashMap<String, (Instant, T)>>,
}

impl<T> Expiring<T> {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::default(),
        }
    }

    fn insert(&self, value: T) -> String {
        let id = random_id();
        let mut entries = self.entries.lock().unwrap();
        // Clearing expired entries here also stops sessions in unused codes
        // from staying in memory.
        entries.retain(|_, (created, _)| created.elapsed() < self.ttl);
        if entries.len() >= MAX_ENTRIES {
            let oldest = entries
                .iter()
                .min_by_key(|(_, (created, _))| *created)
                .map(|(id, _)| id.clone());
            oldest.and_then(|id| entries.remove(&id));
        }
        entries.insert(id.clone(), (Instant::now(), value));
        id
    }

    fn with<R>(&self, id: &str, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        let mut entries = self.entries.lock().unwrap();
        let (created, value) = entries.get_mut(id)?;
        (created.elapsed() < self.ttl).then(|| f(value))
    }

    fn take(&self, id: &str) -> Option<T> {
        let (created, value) = self.entries.lock().unwrap().remove(id)?;
        (created.elapsed() < self.ttl).then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_can_be_taken_once() {
        let store = Expiring::new(Duration::from_secs(60));
        let id = store.insert(1);
        assert_eq!(store.with(&id, |v| *v), Some(1));
        assert_eq!(store.take(&id), Some(1));
        assert_eq!(store.take(&id), None);
    }

    #[test]
    fn entries_expire() {
        let store = Expiring::new(Duration::ZERO);
        let id = store.insert(1);
        assert_eq!(store.with(&id, |v| *v), None);
        assert_eq!(store.take(&id), None);
    }

    #[test]
    fn a_full_store_drops_the_oldest() {
        let store = Expiring::new(Duration::from_secs(600));
        let first = store.insert(0);
        {
            let mut entries = store.entries.lock().unwrap();
            for n in 1..MAX_ENTRIES {
                entries.insert(n.to_string(), (Instant::now(), n));
            }
        }
        let last = store.insert(MAX_ENTRIES);
        assert_eq!(store.entries.lock().unwrap().len(), MAX_ENTRIES);
        assert!(store.take(&first).is_none());
        assert!(store.take(&last).is_some());
    }
}
