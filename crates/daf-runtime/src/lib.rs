//! One tokio runtime for the whole process, and the `Handle`/`Runtime` surface
//! that keeps spawn/block-on from racing an un-initialised runtime.
#![allow(clippy::assertions_on_constants)]
use std::sync::OnceLock;
use tokio::runtime::Runtime as TokioRuntime;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

#[derive(Debug, Clone)]
/// A cloneable handle onto the process runtime.
pub struct Handle {
    inner: tokio::runtime::Handle,
}

impl Handle {
    /// The handle for the current thread's runtime; a debug assert fails here
    /// if the runtime was never entered, so tests fail at the call site.
    pub fn current() -> Self {
        debug_assert!(RUNTIME.get().is_some(), "tokio runtime not initialised");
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
        debug_assert!(RUNTIME.get().is_some(), "tokio runtime not initialised");
        self.inner.spawn(future);
    }
}

#[derive(Debug)]
/// The process runtime wrapper; construct one, install it, and drive work
/// through handles built from it.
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
        debug_assert!(RUNTIME.get().is_some(), "tokio runtime not initialised");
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
        debug_assert!(RUNTIME.get().is_some(), "tokio runtime not initialised");
        self.inner.block_on(future)
    }
}
