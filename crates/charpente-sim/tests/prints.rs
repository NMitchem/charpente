//! An app may print while a simulated run is in progress. `sim_tests!` once
//! held stdout's lock for the whole batch, so a run that printed waited for the
//! batch's end, which waited for the run.

use charpente_sim::Sim;
use std::sync::Once;
use std::time::Duration;

/// A hang is a poor report, so a print that waits is ended by name.
#[allow(clippy::disallowed_methods)] // a watchdog outside the simulation, on real time
fn watch() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        eprintln!("a run that prints is still waiting for stdout after 60 s");
        std::process::abort();
    });
}

fn a_run_that_prints_ends(_: &mut Sim) -> Result<(), String> {
    static FIRST: Once = Once::new();
    FIRST.call_once(|| {
        watch();
        println!("a run printed this");
    });
    Ok(())
}

charpente_sim::sim_tests! { a_run_that_prints_ends }
