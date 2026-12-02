// A header name is an RFC 9110 token. One holding a space can never arrive,
// so a required argument bound to it would answer every request with a 400
// its sender cannot fix. Refused with the rule `intent = header(…)` uses.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`,
// binding `X-Signature`.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers(sig = "X Signature"))]
fn delivery(tx: &mut charpente::Tx, sig: String) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, sig);
    Ok(())
}

fn main() {}
