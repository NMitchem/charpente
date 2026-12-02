// `headers()` declares that the route reads no header, which is what leaving
// the clause out already says: a typo or a half-finished edit, refused like
// `emits()`.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`, the
// clause with its two entries.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers())]
fn delivery(tx: &mut charpente::Tx) -> Result<(), charpente::http::ApiError> {
    let _ = tx;
    Ok(())
}

fn main() {}
