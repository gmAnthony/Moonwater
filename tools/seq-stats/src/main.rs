use std::process::ExitCode;

fn main() -> ExitCode {
    moonwater_cli_support::run(seq_stats::TOOL, || {
        seq_stats::main(moonwater_cli_support::Args::from_env())
    })
}
