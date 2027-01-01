//! `charpente` — the CLI: `test --sim` (seeded parallel runs under faults),
//! `test --mutants` (scoped mutation run; the ruling is in the oracle-density spec),
//! `verdict` (one record of everything a run judged and every hole, green only
//! when each is argued), `promote`/`switchover` (replication control verbs),
//! `describe` (the machine-readable contract), `restore` (rebuild a data
//! directory from an object-storage archive), `new` (scaffold an app),
//! `gen-client`/`check-client` (the TypeScript client and its staleness gate),
//! `serve` (DESIGN.md §7).

mod builds;
mod ctl;
mod describe;
mod genclient;
mod mutants;
mod new;
mod restore;
#[cfg(test)]
#[path = "../tests/scratch/mod.rs"]
mod scratch;
mod sim;
mod verdict;

#[allow(clippy::disallowed_methods)] // the tool's own edge: its arguments and its exit code
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match (
        args.first().map(String::as_str),
        args.get(1).map(String::as_str),
    ) {
        (Some("test"), Some("--sim")) => sim::run(&args[2..]),
        (Some("test"), Some("--mutants")) => mutants::run(&args[2..]),
        (Some("promote"), _) => ctl::run(&args),
        (Some("switchover"), _) => ctl::run(&args),
        (Some("describe"), _) => describe::run(&args[1..]),
        (Some("restore"), _) => restore::run(&args[1..]),
        (Some("new"), _) => new::run(&args[1..]),
        (Some("gen-client"), _) => genclient::generate(&args[1..]),
        (Some("check-client"), _) => genclient::check(&args[1..]),
        (Some("verdict"), _) => verdict::run(&args[1..]),
        (Some("--version" | "-V"), _) => {
            println!("charpente {}", env!("CARGO_PKG_VERSION"));
            0
        }
        _ => {
            eprintln!(
                "usage: charpente --version\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
                sim::USAGE,
                mutants::USAGE,
                verdict::USAGE,
                ctl::USAGE,
                describe::USAGE,
                restore::USAGE,
                new::USAGE,
                genclient::USAGE
            );
            2
        }
    };
    std::process::exit(code);
}
