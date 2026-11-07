use std::process::ExitCode;

fn main() -> ExitCode {
    moonwater_cli_support::run(seq_filter::TOOL, || {
        seq_filter::main(moonwater_cli_support::Args::from_env())
    })
}
