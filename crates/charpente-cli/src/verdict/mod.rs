//! `charpente verdict`: one record of what a run judged, what it found and what
//! nothing checked.

mod app;
mod fence;
mod holes;
mod identity;

use std::path::PathBuf;

fn not_built() -> i32 {
    eprintln!(
        "charpente verdict is not built yet: this build runs only `charpente verdict --fence-only [--dir PATH]` (for charpente's own tests)."
    );
    2
}

/// Until the verb is built, only its fence stage runs: it prints the holes and
/// the forced clippy run as JSON, and exits 0 when both are clean, 1 when not,
/// 2 when it could not run.
pub fn run(args: &[String]) -> i32 {
    let mut fence_only = false;
    let mut dir = PathBuf::from(".");
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fence-only" => fence_only = true,
            "--dir" => match args.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return not_built(),
            },
            _ => return not_built(),
        }
    }
    if !fence_only {
        return not_built();
    }
    let fence = app::resolve(&dir).and_then(|app| {
        let scratch = app.dir.join("target/charpente");
        fence::check(&app, &scratch)
    });
    match fence {
        Ok((holes, clippy)) => {
            let clean = clippy.passed && holes.is_empty();
            let json = serde_json::json!({ "holes": holes, "clippy": clippy });
            println!(
                "{}",
                serde_json::to_string_pretty(&json).expect("a JSON value always serializes")
            );
            if clean { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}
