//! FerroIDE's background Tokio runtime (ADR-002, plan §5.4).
//!
//! The UI and the logic run on GPUI's executors; libraries that need Tokio
//! — `sqlx` and `tiberius` (Database Tools), `reqwest` (HTTP Client) and
//! `bollard` (Docker) — run their futures here instead. The runtime has
//! two worker threads and is created the first time one of those tools is
//! used, never at startup: [`started`] stays `false` in a window where no
//! Stage 12 tool was opened (the tools' Definition of Done).
//!
//! [`run`] spawns a future on the runtime and returns an executor-agnostic
//! future of its output, which GPUI's background executor (or a plain
//! `smol::block_on` in tests) can await. Dropping the returned future
//! aborts the task, so a dropped GPUI `Task` cancels the work.

use std::{
    future::Future,
    pin::Pin,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

use tokio::runtime::{Builder, Handle, Runtime};

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

/// Worker threads of the runtime.
pub const WORKER_THREADS: usize = 2;

/// Whether the runtime exists (some Tokio-based tool has been used).
pub fn started() -> bool {
    STARTED.load(Ordering::SeqCst)
}

/// The runtime's handle, creating the runtime on first use.
pub fn handle() -> Handle {
    RUNTIME
        .get_or_init(|| {
            STARTED.store(true, Ordering::SeqCst);
            Builder::new_multi_thread()
                .worker_threads(WORKER_THREADS)
                .thread_name("ferro-tokio")
                .enable_all()
                .build()
                .expect("cannot start the background Tokio runtime")
        })
        .handle()
        .clone()
}

/// Run `future` on the runtime; the returned future resolves with its
/// output on any executor. Dropping it aborts the task.
pub fn run<F, T>(future: F) -> Spawned<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    Spawned {
        task: handle().spawn(future),
    }
}

/// Run a blocking closure on the runtime's blocking pool.
pub fn run_blocking<F, T>(f: F) -> Spawned<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    Spawned {
        task: handle().spawn_blocking(f),
    }
}

/// A task on the runtime, awaited from another executor.
pub struct Spawned<T> {
    task: tokio::task::JoinHandle<T>,
}

impl<T> Future for Spawned<T> {
    type Output = anyhow::Result<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // A `JoinHandle` only needs a waker, not the Tokio context, to be
        // polled from another executor.
        match Pin::new(&mut self.task).poll(cx) {
            Poll::Ready(Ok(value)) => Poll::Ready(Ok(value)),
            Poll::Ready(Err(err)) if err.is_cancelled() => {
                Poll::Ready(Err(anyhow::anyhow!("the task was cancelled")))
            }
            Poll::Ready(Err(err)) => Poll::Ready(Err(anyhow::anyhow!("the task panicked: {err}"))),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<T> Drop for Spawned<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Block the current (non-runtime) thread on `future`, run on the runtime.
/// For tests and command-line tools; never call it on the UI thread.
pub fn block_on<F, T>(future: F) -> anyhow::Result<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    futures::executor::block_on(run(future))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn runs_tokio_futures_from_another_executor() {
        let value = smol::block_on(run(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            21 * 2
        }))
        .unwrap();
        assert_eq!(value, 42);
        assert!(started());
    }

    #[test]
    fn dropping_the_future_aborts_the_task() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let spawned = run(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let _ = tx.send(());
        });
        drop(spawned);
        // The task was aborted, so its sender is dropped without sending.
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
    }

    #[test]
    fn panics_become_errors() {
        let result = block_on(async {
            if started() {
                panic!("boom");
            }
        });
        assert!(result.unwrap_err().to_string().contains("panicked"));
    }
}
