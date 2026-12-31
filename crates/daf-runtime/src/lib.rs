//! A thin wrapper over tokio's `Runtime`/`Handle` for DAF crates that want
//! a DAF-named runtime type.
//!
//! There is deliberately no process-global runtime and no install step:
//! an earlier revision carried a `static RUNTIME: OnceLock<Runtime>` that
//! nothing ever set, plus `debug_assert!`s on it in every method — so in
//! debug builds every call panicked, and the crate docs claimed an
//! initialisation guarantee that never existed (audit #38). What remains
//! is tokio's own contract, stated plainly on each method.
use tokio::runtime::Runtime as TokioRuntime;

#[derive(Debug, Clone)]
/// A cloneable handle onto a tokio runtime.
pub struct Handle {
    inner: tokio::runtime::Handle,
}

impl Handle {
    /// The handle for the runtime context the current thread is inside.
    ///
    /// Panics if called outside a runtime context — that is tokio's
    /// contract for `tokio::runtime::Handle::current`, unchanged here.
    pub fn current() -> Self {
        debug_assert!(
            tokio::runtime::Handle::try_current().is_ok(),
            "Handle::current called outside a runtime context"
        );
        Self {
            inner: tokio::runtime::Handle::current(),
        }
    }

    /// Schedules a future onto the runtime, detached from the caller.
    pub fn spawn<F>(&self, future: F)
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.inner.spawn(future);
    }
}

#[derive(Debug)]
/// A tokio multi-threaded runtime under a DAF name. Construct one and
/// drive work through it or through handles built from it; nothing is
/// installed globally.
pub struct Runtime {
    inner: TokioRuntime,
}

impl Runtime {
    /// Builds the tokio multi-threaded runtime; `Err` on IO/config failure.
    pub fn new() -> Result<Self, std::io::Error> {
        TokioRuntime::new().map(|inner| Self { inner })
    }

    /// A handle onto this runtime.
    pub fn handle(&self) -> Handle {
        Handle {
            inner: self.inner.handle().clone(),
        }
    }

    /// Drives `future` to completion on the caller's thread, as the runtime's
    /// entry point (call from `main`, never from inside runtime threads).
    pub fn block_on<F>(&self, future: F) -> F::Output
    where
        F: std::future::Future,
    {
        debug_assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "Runtime::block_on called from inside a runtime context (tokio panics here)"
        );
        self.inner.block_on(future)
    }
}
