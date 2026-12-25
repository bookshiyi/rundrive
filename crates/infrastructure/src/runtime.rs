use std::future::Future;
use std::sync::mpsc;
use std::time::Duration;

use rundrive_application::{TaskFuture, TaskSpawner, Timer};
use tokio::runtime::Handle;

/// Dedicated multi-thread Tokio runtime on a background thread.
///
/// CPUI has its own event loop and is not a Tokio reactor, so all HTTP,
/// keyring, and async filesystem work runs here and results cross back over
/// channels.
pub struct BackendRuntime {
    handle: Handle,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BackendRuntime {
    pub fn start() -> Result<Self, std::io::Error> {
        let (handle_tx, handle_rx) = mpsc::channel();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("rundrive-backend".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .thread_name("rundrive-worker")
                    .build()
                    .expect("failed to create the Tokio runtime");
                handle_tx
                    .send(runtime.handle().clone())
                    .expect("runtime owner thread is alive");
                runtime.block_on(async move {
                    let _ = shutdown_rx.await;
                });
                runtime.shutdown_timeout(std::time::Duration::from_secs(2));
            })?;
        let handle = handle_rx
            .recv()
            .map_err(|_| std::io::Error::other("backend runtime stopped during startup"))?;
        Ok(Self {
            handle,
            shutdown: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.handle.spawn(future)
    }
}

impl TaskSpawner for BackendRuntime {
    fn spawn(&self, task: TaskFuture) {
        drop(self.handle.spawn(task));
    }
}

/// Tokio-backed sleep used by the transfer queue's rate-limit pause.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokioTimer;

impl Timer for TokioTimer {
    fn sleep(&self, duration: Duration) -> TaskFuture {
        Box::pin(tokio::time::sleep(duration))
    }
}

impl Drop for BackendRuntime {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawned_tasks_run_on_the_backend_runtime() {
        let runtime = BackendRuntime::start().unwrap();
        let (tx, rx) = mpsc::channel();
        runtime.spawn(async move {
            tx.send(42u8).unwrap();
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            42
        );
    }
}
