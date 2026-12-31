//! Regression tests for audit #38.
//!
//! Before the fix, every method on `Runtime`/`Handle` carried a
//! `debug_assert!` on a `static RUNTIME: OnceLock<Runtime>` that nothing
//! in the workspace ever set — so in debug builds (the test profile)
//! every call below panicked with "tokio runtime not initialised".
//! These tests exercise the whole surface; they fail against the pre-fix
//! code in debug builds and pass after it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn runtime_surface_works_without_any_global_install() {
    let runtime = daf_runtime::Runtime::new().expect("runtime builds");
    let handle = runtime.handle();

    // block_on drives a future to completion and returns its output.
    let sum = runtime.block_on(async { 20 + 22 });
    assert_eq!(sum, 42);

    // Handle::current resolves inside a runtime context, and spawn
    // through both handle flavours actually runs the future.
    let counter = Arc::new(AtomicU64::new(0));
    let c1 = Arc::clone(&counter);
    let c2 = Arc::clone(&counter);
    runtime.block_on(async move {
        let current = daf_runtime::Handle::current();
        current.spawn(async move {
            c1.fetch_add(1, Ordering::SeqCst);
        });
        handle.spawn(async move {
            c2.fetch_add(10, Ordering::SeqCst);
        });
        // Let the spawned tasks run before the runtime context closes.
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    });
    assert_eq!(counter.load(Ordering::SeqCst), 11);
}
