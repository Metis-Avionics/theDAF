//! Child-side worker loop. This code runs INSIDE the spawned worker
//! process (entered via the hidden `__worker` subcommand in `main.rs`).
//!
//! By construction the worker has no pool API and no spawn API in scope:
//! it receives one line-delimited JSON request at a time on stdin and
//! writes one response line on stdout. Job kinds are a closed enum
//! dispatched here — a job payload is data, never code, and payload
//! fields are never consulted for scheduling/admission decisions (those
//! are made by the parent from the authenticated envelope only).

use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Per-process mutable state, used by the `inc` job kind to prove that a
/// replacement worker starts from clean state: the counter lives in the
/// child process's memory and dies with it.
static INC_COUNTER: AtomicUsize = AtomicUsize::new(0);

pub fn run_worker() -> ! {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    // Readiness handshake: exactly one line before any job is accepted.
    let _ = writeln!(stdout, "{}", json!({"ready": true}));
    let _ = stdout.flush();

    let mut lines = stdin.lock().lines();
    while let Some(Ok(line)) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue, // parent never sends malformed lines
        };
        let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
        let kind = req.get("kind").and_then(Value::as_str).unwrap_or("");
        let payload = req.get("payload").cloned().unwrap_or(Value::Null);
        let result = dispatch(kind, &payload);
        let _ = writeln!(
            stdout,
            "{}",
            json!({"id": id, "ok": true, "result": result})
        );
        let _ = stdout.flush();
    }
    std::process::exit(0);
}

fn dispatch(kind: &str, payload: &Value) -> Value {
    match kind {
        // Return the payload unchanged.
        "echo" => payload.clone(),
        // Deterministic integer sum (index order, integer arithmetic).
        "sum" => {
            let s: i64 = payload
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).sum())
                .unwrap_or(0);
            json!(s)
        }
        // Sleep for payload milliseconds (simulates a long job).
        "sleep" => {
            let ms = payload.as_u64().unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_millis(ms));
            json!("slept")
        }
        // Runaway job: never returns. The parent must kill us.
        "spin" => loop {
            std::hint::spin_loop();
        },
        // Deliberate crash: panic in job code. Kills THIS process only.
        "panic" => panic!("deliberate job panic (procpool test fixture)"),
        // Deliberate abort: not even unwinding saves this process.
        "abort" => std::process::abort(),
        // Poisoned output: emit a corrupt (non-protocol) line as our
        // response. The parent must treat the worker as poisoned,
        // retire it, and never reuse its memory.
        "corrupt" => {
            println!("THIS IS NOT PROTOCOL {{{{ garbage");
            use std::io::Write as _;
            let _ = std::io::stdout().flush();
            json!("corrupt-response-placeholder")
        }
        // Stateful increment: proves per-process state isolation and
        // clean state on a replacement worker.
        "inc" => json!(INC_COUNTER.fetch_add(1, Ordering::SeqCst) + 1),
        // Allocate payload MiB and touch every page (rlimit test hook).
        "alloc" => {
            let mib = payload.as_u64().unwrap_or(0) as usize;
            let mut v: Vec<u8> = Vec::new();
            for _ in 0..mib {
                let mut chunk = vec![0u8; 1 << 20];
                for b in chunk.iter_mut().step_by(4096) {
                    *b = 1;
                }
                v.append(&mut chunk);
            }
            json!(v.len() / (1 << 20))
        }
        other => json!({"error": format!("unknown job kind: {other}")}),
    }
}
