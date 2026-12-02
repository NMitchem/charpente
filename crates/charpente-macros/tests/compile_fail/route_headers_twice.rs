// A route declares its headers in one list. A second `headers(…)` is a typo
// or a bad merge, refused like every other repeated flag.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`, the
// same two headers in one clause.
use charpente::route;

#[route(
    POST "/hooks/deliveries",
    public,
    headers(sig = "X-Signature"),
    headers(trace = "X-Trace")
)]
fn delivery(
    tx: &mut charpente::Tx,
    sig: String,
    trace: String,
) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, sig, trace);
    Ok(())
}

fn main() {}
