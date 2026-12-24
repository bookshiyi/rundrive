use std::sync::Arc;

use async_trait::async_trait;
use rundrive_application::{SyncRunGate, SyncRunGuard};

/// Tokio-backed run gate.
///
/// `begin_sign_out` cancels the current run and acquires this lock, holding it
/// until credentials have been cleared. `cancel_and_wait` also waits here.
/// A new run cannot start until sign-out has finished clearing credentials.
pub struct TokioRunGate {
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl TokioRunGate {
    pub fn new() -> Self {
        Self {
            lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
}

impl Default for TokioRunGate {
    fn default() -> Self {
        Self::new()
    }
}

struct TokioRunGuard {
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl SyncRunGuard for TokioRunGuard {}

#[async_trait]
impl SyncRunGate for TokioRunGate {
    async fn acquire(&self) -> Box<dyn SyncRunGuard> {
        Box::new(TokioRunGuard {
            _guard: self.lock.clone().lock_owned().await,
        })
    }

    async fn wait_idle(&self) {
        let _guard = self.lock.lock().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_idle_blocks_until_the_guard_drops() {
        let gate = Arc::new(TokioRunGate::new());
        let guard = gate.acquire().await;
        let waiting = {
            let gate = gate.clone();
            tokio::spawn(async move { gate.wait_idle().await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!waiting.is_finished());
        drop(guard);
        waiting.await.unwrap();
    }
}
