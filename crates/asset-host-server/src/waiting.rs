//! Sign-ins that have begun and aren't finished. Anyone can begin one, so there's room for so many
//! and no more.
// TODO(shared): 2026-12-28-sign-in-limits

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
    time::SystemTime,
};

use mbr_auth_core::{Challenge, ChallengeKind, ChallengeStore, StoreError};

/// Each takes about a kilobyte. More than this at once isn't people.
const MOST: usize = 10_000;

#[derive(Clone, Default)]
pub(crate) struct Waiting(Arc<Mutex<VecDeque<Challenge>>>);

impl Waiting {
    fn with<T>(&self, change: impl FnOnce(&mut VecDeque<Challenge>) -> T) -> T {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl ChallengeStore for Waiting {
    async fn insert(&self, c: &Challenge) -> Result<(), StoreError> {
        self.with(|all| {
            if all.iter().any(|a| a.id == c.id) {
                return Err(StoreError::Conflict);
            }
            // The oldest goes, so a flood can't keep the next person out.
            while all.len() >= MOST {
                all.pop_front();
            }
            all.push_back(c.clone());
            Ok(())
        })
    }

    async fn take(&self, id: &str, kind: ChallengeKind, now: SystemTime) -> Result<Option<Challenge>, StoreError> {
        Ok(self.with(|all| {
            let place = all.iter().position(|c| c.id == id && c.kind == kind)?;
            all.remove(place).filter(|c| c.expires_at > now)
        }))
    }

    async fn sweep(&self, now: SystemTime) -> Result<u64, StoreError> {
        Ok(self.with(|all| {
            let before = all.len();
            all.retain(|c| c.expires_at > now);
            (before - all.len()) as u64
        }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    #[tokio::test]
    async fn a_flood_pushes_out_the_oldest_and_never_takes_more_room() {
        let waiting = Waiting::default();
        let begun = |n: usize| Challenge {
            id: n.to_string(),
            kind: ChallengeKind::OidcLogin,
            user_id: None,
            payload: serde_json::Value::Null,
            created_at: UNIX_EPOCH,
            expires_at: UNIX_EPOCH + Duration::from_secs(600),
        };
        for n in 0..MOST + 5 {
            waiting.insert(&begun(n)).await.unwrap();
        }
        assert_eq!(waiting.with(|all| all.len()), MOST);
        let take = async |n: usize, at: u64| {
            let at = UNIX_EPOCH + Duration::from_secs(at);
            waiting.take(&n.to_string(), ChallengeKind::OidcLogin, at).await.unwrap()
        };
        assert_eq!(take(4, 0).await, None);
        assert!(take(5, 0).await.is_some());
        assert_eq!(take(5, 0).await, None);
        assert_eq!(take(6, 600).await, None);
        assert_eq!(waiting.sweep(UNIX_EPOCH + Duration::from_secs(600)).await.unwrap(), MOST as u64 - 2);
    }
}
