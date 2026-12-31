//! Unhappy-path proofs for daf-runtime: block_on/handle/spawn actually run
//! (the process-runtime static was asserted but never initialised, so every
//! entry point panicked in debug builds), and `Handle::current` outside a
//! runtime fails loudly instead of fabricating a handle.

use daf_runtime::{Handle, Runtime};

#[test]
fn runtime_block_on_and_handle_spawn_actually_run() {
    let runtime = Runtime::new().expect("runtime builds");
    assert_eq!(runtime.block_on(async { 40 + 2 }), 42);
    let handle = runtime.handle();
    let joined = runtime.block_on(async move {
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let _ = tx.send(7);
        });
        rx.await.expect("spawned task ran")
    });
    assert_eq!(joined, 7);
}

#[test]
fn handle_current_inside_a_runtime_resolves() {
    let runtime = Runtime::new().expect("runtime builds");
    runtime.block_on(async {
        let handle = Handle::current();
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let _ = tx.send(1);
        });
        assert_eq!(rx.await.expect("spawned task ran"), 1);
    });
}

#[test]
#[should_panic]
fn handle_current_outside_a_runtime_fails_loudly() {
    let _handle = Handle::current();
}
