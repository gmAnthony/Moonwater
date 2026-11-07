use std::process::ExitCode;

fn main() -> ExitCode {
    moonwater_cli_support::run(fasta_subseq::TOOL, || {
        fasta_subseq::main(moonwater_cli_support::Args::from_env())
    })
}
