//! Argon2id with bounded concurrency and a bounded queue, because each run is expensive.

use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHasher as _, PasswordVerifier as _, phc::PasswordHash},
};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

use crate::DependencyError;

const QUEUE_PER_SLOT: usize = 8;
const QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// Too many password operations are waiting, or one failed internally.
#[derive(Debug)]
pub struct PasswordBusy;

pub struct PasswordHasher {
    argon: Argon2<'static>,
    running: Arc<Semaphore>,
    admitted: Arc<Semaphore>,
}

impl PasswordHasher {
    pub fn new(
        memory_kib: u32,
        iterations: u32,
        parallelism: u32,
        max_concurrency: u32,
    ) -> Result<Self, DependencyError> {
        let params = Params::new(memory_kib, iterations, parallelism, None)
            .map_err(|_| DependencyError("argon2 parameters"))?;
        let slots = max_concurrency.max(1) as usize;
        Ok(Self {
            argon: Argon2::new(Algorithm::Argon2id, Version::V0x13, params),
            running: Arc::new(Semaphore::new(slots)),
            admitted: Arc::new(Semaphore::new(slots * (1 + QUEUE_PER_SLOT))),
        })
    }

    pub async fn hash(&self, password: String) -> Result<String, PasswordBusy> {
        self.run(move |argon| {
            argon
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
                .map_err(|_| PasswordBusy)
        })
        .await
    }

    pub async fn verify(&self, password: String, hash: String) -> Result<bool, PasswordBusy> {
        self.run(move |argon| {
            let hash = PasswordHash::new(&hash).map_err(|_| PasswordBusy)?;
            Ok(argon.verify_password(password.as_bytes(), &hash).is_ok())
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Argon2<'static>) -> Result<T, PasswordBusy> + Send + 'static,
    ) -> Result<T, PasswordBusy> {
        let admitted = self
            .admitted
            .clone()
            .try_acquire_owned()
            .map_err(|_| PasswordBusy)?;
        let running = tokio::time::timeout(QUEUE_TIMEOUT, self.running.clone().acquire_owned())
            .await
            .map_err(|_| PasswordBusy)?
            .map_err(|_| PasswordBusy)?;
        let argon = self.argon.clone();
        // The permits move along: a disconnecting client cannot free a slot that still computes.
        tokio::task::spawn_blocking(move || {
            let _permits = (admitted, running);
            work(&argon)
        })
        .await
        .map_err(|_| PasswordBusy)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verifies_only_the_right_password() -> Result<(), Box<dyn std::error::Error>> {
        let hasher = PasswordHasher::new(64, 1, 1, 1)?;
        let hash = hasher
            .hash("correct horse".into())
            .await
            .map_err(|_| "busy")?;
        assert!(hash.starts_with("$argon2id$v=19$m=64,t=1,p=1$"));
        for (password, expected) in [("correct horse", true), ("correct horse ", false)] {
            let result = hasher.verify(password.into(), hash.clone()).await;
            assert_eq!(result.ok(), Some(expected));
        }
        Ok(())
    }

    #[tokio::test]
    async fn excess_work_is_refused_instead_of_queued_forever()
    -> Result<(), Box<dyn std::error::Error>> {
        let hasher = PasswordHasher::new(64, 1, 1, 1)?;
        let _all = hasher
            .admitted
            .clone()
            .acquire_many_owned(1 + QUEUE_PER_SLOT as u32)
            .await?;
        assert!(hasher.hash("password".into()).await.is_err());
        Ok(())
    }
}
