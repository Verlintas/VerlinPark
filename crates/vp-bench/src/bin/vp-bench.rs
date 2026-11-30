use std::process::ExitCode;

use clap::Parser;
use vp_bench::cli::{BenchCli, execute};

/// The benchmark drives the real nested Leader/Manager/Worker/Labour runtime.
/// A debug build needs substantially more than tokio's 2 MiB default worker
/// stack; a 3-trial live plan run overflowed there before any report was
/// written. Mirror `vp-cli`'s explicit stack budget instead of relying on the
/// platform default.
const BENCH_STACK_BYTES: usize = 32 * 1024 * 1024;

fn main() -> ExitCode {
    let cli = BenchCli::parse();
    let json = cli.json;
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(BENCH_STACK_BYTES)
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("vp-bench: failed to start the benchmark runtime: {error}");
            return ExitCode::from(2);
        }
    };
    let outcome = runtime.block_on(execute(cli.command, json));
    match outcome {
        Ok(outcome) => {
            if json {
                if let Some(value) = outcome.json {
                    match serde_json::to_string_pretty(&value) {
                        Ok(text) => println!("{text}"),
                        Err(error) => {
                            eprintln!("vp-bench: failed to print JSON: {error}");
                            return ExitCode::from(2);
                        }
                    }
                }
            } else {
                print!("{}", outcome.human);
            }
            ExitCode::from(outcome.exit_code as u8)
        }
        Err(error) => {
            eprintln!("vp-bench: {error:#}");
            ExitCode::from(2)
        }
    }
}
