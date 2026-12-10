//! Operator tools are separate from the deployed service package.
mod common;
mod dataset;
mod evaluation;
mod replay;
mod unicode;

use common::{Args, Error, Result};
use std::process::ExitCode;

const USAGE: &str = "usage: zion-tools {benchmark|evaluate|evaluate-retrieval|dataset|replay-extraction|gen-unicode} [options]";

fn run() -> Result<bool> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(|| Error::new(USAGE))?;
    let args = Args::parse(args)?;
    match command.as_str() {
        "benchmark" => evaluation::benchmark(&args),
        "evaluate" => evaluation::evaluate(&args),
        "evaluate-retrieval" => evaluation::retrieval(&args),
        "dataset" => dataset::build(&args),
        "replay-extraction" => replay::run(&args),
        "gen-unicode" => unicode::run(&args),
        _ => Err(Error::new(USAGE).into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("zion-tools: {error}");
            ExitCode::FAILURE
        }
    }
}
