// Header names are case-insensitive, so `X-Sig` and `x-sig` are one header,
// and two arguments bound to it would read the same value. Refused, naming
// the second spelling.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`, two
// distinct headers in one clause.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers(sig = "X-Sig", again = "x-sig"))]
fn delivery(
    tx: &mut charpente::Tx,
    sig: String,
    again: String,
) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, sig, again);
    Ok(())
}

fn main() {}
