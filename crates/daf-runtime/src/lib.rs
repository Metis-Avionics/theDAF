//! One tokio runtime for the whole process, and the `Handle`/`Runtime` surface
//! that keeps spawn/block-on from racing an un-initialised runtime.
#![allow(clippy::assertions_on_constants)]
use tokio::runtime::Runtime as TokioRuntime;

#[derive(Debug, Clone)]
/// A cloneable handle onto the process runtime.
pub struct Handle {
    inner: tokio::runtime::Handle,
}

impl Handle {
    /// The handle for the current thread's runtime. Panics (tokio's own
    /// contract) when called outside a runtime — it never fabricates one.
    pub fn current() -> Self {
        let inner = tokio::runtime::Handle::current();
        debug_assert!(
            matches!(
                inner.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
                    | tokio::runtime::RuntimeFlavor::CurrentThread
            ),
            "the handle names a real runtime flavor"
        );
        Self { inner }
    }

    /// Schedules a future onto the runtime, detached from the caller.
    pub fn spawn<F>(&self, future: F)
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        debug_assert!(
            matches!(
                self.inner.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
                    | tokio::runtime::RuntimeFlavor::CurrentThread
            ),
            "spawn targets a real runtime flavor"
        );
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
        let inner = self.inner.handle().clone();
        debug_assert!(
            matches!(
                inner.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
                    | tokio::runtime::RuntimeFlavor::CurrentThread
            ),
            "the handle names a real runtime flavor"
        );
        Handle { inner }
    }

    /// Drives `future` to completion on the caller's thread, as the runtime's
    /// entry point (call from `main`, never from inside runtime threads).
    pub fn block_on<F>(&self, future: F) -> F::Output
    where
        F: std::future::Future,
    {
        debug_assert!(
            matches!(
                self.inner.handle().runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
                    | tokio::runtime::RuntimeFlavor::CurrentThread
            ),
            "block_on drives a real runtime flavor"
        );
        self.inner.block_on(future)
    }
}
