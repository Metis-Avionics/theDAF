//! procpool binary. Two modes:
//! * `procpool __worker` — hidden subcommand: run the child worker
//!   loop. This is the ONLY mode the pool spawns, and it is how the
//!   pool binary doubles as its own worker binary.
//! * anything else — print a short usage note (the pool is a library;
//!   see examples/load_demo.rs for a runnable driver).

fn main() {
    let arg = std::env::args().nth(1);
    if arg.as_deref() == Some("__worker") {
        procpool::worker::run_worker();
    }
    eprintln!(
        "procpool: library prototype. Run the load demo with:\n  \
         cargo run --example load_demo"
    );
}
