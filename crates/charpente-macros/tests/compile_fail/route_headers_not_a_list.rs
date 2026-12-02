// `headers` binds each header a route reads to the argument it arrives in,
// so it is a list of `arg = "Name"` entries. Written as `intent` is (one
// header, no binding), it would leave the handler with no argument name to
// check: refused by name, at the word.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`, the
// same clause written `headers(sig = "X-Signature", …)`.
//
// Paths are fully qualified so the dropped expansion leaves no unused-import
// warnings in the pinned .stderr.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers = "X-Signature")]
fn delivery(tx: &mut charpente::Tx, sig: String) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, sig);
    Ok(())
}

fn main() {}
