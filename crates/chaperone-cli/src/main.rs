mod gate;
mod mcp;
mod paths;
mod queue;
mod run;
mod skill;
mod upgrade;
mod wrap;

use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

use chaperone_core::{policy, receipt, scrub};

const USAGE: &str = "usage:
  chaperone wrap-mcp [--policy FILE] [--receipts FILE] [--pass-media]
                     [--pass-server-stderr] [--receipts-v2]
                     [--share-caps]
                     -- <mcp server command>
  chaperone run --tool NAME [--policy FILE] [--receipts FILE]
                [--timeout SECONDS] [--receipts-v2] -- <command>
  chaperone call TOOL [--args JSON] [--policy FILE] [--receipts FILE]
                 [--timeout SECONDS] [--receipts-v2] -- <mcp server command>
  chaperone mcp-to-cli --out DIR [--name NAME] [--policy FILE]
                       [--receipts FILE] [--receipts-v2] -- <mcp server command>
  chaperone wrap-skill SKILL_DIR --out DIR [--name NAME] [--policy FILE]
                       [--receipts-v2]
  chaperone gate [--policy FILE] [--receipts FILE] [--receipts-v2]
  chaperone policy check <chaperone.yaml>
  chaperone receipts verify <log.jsonl>
  chaperone scrub [--max-bytes N] < input
  chaperone upgrade --check
  chaperone migrate-paths
  chaperone --version";

const MAX_INPUT: u64 = 16 * 1024 * 1024;

fn scrub_stdin(max: usize) -> Result<(), String> {
    let mut input = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() as u64 > MAX_INPUT {
        return Err("input is larger than 16 MiB".into());
    }
    let out = scrub::scrub(&String::from_utf8_lossy(&input), max);
    std::io::stdout()
        .write_all(out.as_bytes())
        .map_err(|e| e.to_string())
}

fn dispatch(args: &[&str]) -> Result<ExitCode, String> {
    match args {
        ["--version"] => println!("chaperone {}", env!("CARGO_PKG_VERSION")),
        ["upgrade", "--check"] => return upgrade::check(),
        ["migrate-paths"] => paths::migrate()?,
        ["wrap-mcp", rest @ ..] => wrap::run(rest, USAGE)?,
        ["run", rest @ ..] => return run::run(rest, USAGE),
        ["wrap-skill", rest @ ..] => skill::wrap(rest, USAGE)?,
        ["gate", rest @ ..] => gate::run(rest, USAGE)?,
        ["call", rest @ ..] => return mcp::call(rest, USAGE),
        ["mcp-to-cli", rest @ ..] => mcp::compile(rest, USAGE)?,
        ["policy", "check", path] => {
            let p = policy::Policy::load(Path::new(path)).map_err(|e| e.to_string())?;
            println!("ok: {} tool rule(s)", p.tool_count());
        }
        ["receipts", "verify", path] => {
            let report = receipt::inspect(Path::new(path)).map_err(|e| e.to_string())?;
            println!(
                "ok: {} receipt(s), head {}",
                report.head.count, report.head.sha256
            );
            for id in &report.unresolved {
                eprintln!("unresolved: attempt {id} was authorized and has no result");
            }
            for id in &report.uncertain {
                eprintln!("uncertain: attempt {id} may or may not have taken effect");
            }
        }
        ["scrub"] => scrub_stdin(policy::DEFAULT_MAX_OUTPUT_BYTES)?,
        ["scrub", "--max-bytes", n] => scrub_stdin(n.parse().map_err(|_| USAGE.to_string())?)?,
        _ => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match dispatch(&args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}
