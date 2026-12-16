//! daf-httptest-scan-target — boots the harness's two doors for one bounded
//! window, persisting the state the security lane asserts (see
//! `daf_httptest::boot`). Exit codes: 0 = the window expired and cleanup
//! ran; 2 = any typed boot failure (arguments, provisioning, binding,
//! persistence, serving).

use std::path::PathBuf;

use daf_httptest::boot::{self, BootArgs};

#[tokio::main]
async fn main() {
    match run().await {
        Ok(()) => {}
        Err(failure) => {
            eprintln!("daf-httptest-scan-target: {failure}");
            std::process::exit(2);
        }
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    match boot::boot(args).await {
        Ok(outcome) => {
            println!("daf-http edge:        {}", outcome.edge_url);
            println!("fabric mTLS door:     {}", outcome.fabric_url);
            println!("edge cert sha256:     {}", outcome.edge_cert_sha256);
            println!(
                "query-route fixture:  /query/{}",
                outcome.fixture_resource_id
            );
            println!("persist dir (removed on exit): {}", outcome.persist_dir);
            report_state_files()?;
            Ok(())
        }
        Err(boot_failure) => Err(boot_failure.to_string()),
    }
}

fn report_state_files() -> Result<(), String> {
    for name in [
        "scan-target.state.json",
        "scan-target.endpoints.json",
        "edge-cert.pem",
    ] {
        let path = std::path::Path::new("target")
            .join("daf-httptest")
            .join(name);
        let readable = std::fs::metadata(&path).is_ok();
        println!("persisted: {} (readable: {readable})", path.display());
        debug_assert!(readable, "the boot state is written before serving");
    }
    Ok(())
}

fn parse_args() -> Result<BootArgs, String> {
    let mut args = BootArgs {
        lifetime_secs: 300,
        edge_port: 8059,
        fabric_port: 8069,
        persist_dir: PathBuf::from("target/daf-httptest"),
    };
    let mut argv = std::env::args().skip(1);
    while let Some(flag) = argv.next() {
        match flag.as_str() {
            "--secs" => {
                args.lifetime_secs = next_arg(&mut argv, "--secs")?
                    .parse::<u64>()
                    .map_err(|e| format!("--secs: {e}"))?;
                debug_assert!(args.lifetime_secs <= 3600, "the scan window stays bounded");
            }
            "--edge-port" => {
                args.edge_port = next_arg(&mut argv, "--edge-port")?
                    .parse::<u16>()
                    .map_err(|e| format!("--edge-port: {e}"))?
            }
            "--fabric-port" => {
                args.fabric_port = next_arg(&mut argv, "--fabric-port")?
                    .parse::<u16>()
                    .map_err(|e| format!("--fabric-port: {e}"))?
            }
            "--out-dir" => args.persist_dir = PathBuf::from(next_arg(&mut argv, "--out-dir")?),
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("unknown flag {other}; usage: {}", usage())),
        }
    }
    debug_assert!(
        args.edge_port != 0 && args.fabric_port != 0,
        "ports are explicit"
    );
    Ok(args)
}

fn next_arg(argv: &mut impl Iterator<Item = String>, flag: &'static str) -> Result<String, String> {
    debug_assert!(
        flag.starts_with("--") && flag.len() > 2,
        "flags are non-empty long flags"
    );
    argv.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn usage() -> &'static str {
    let line = "daf-httptest-scan-target [--secs 300] [--edge-port 8059] [--fabric-port 8069] [--out-dir target/daf-httptest]";
    debug_assert!(
        line.contains("--secs") && line.contains("--out-dir"),
        "the usage names the bounds"
    );
    line
}
