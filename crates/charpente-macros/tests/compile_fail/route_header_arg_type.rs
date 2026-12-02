// A header argument is `String`, or `Option<String>` when a request may omit
// the header. Anything else (here a `u64`) is refused by `HeaderArg`'s
// `on_unimplemented`, which says to take the text and parse it in the
// handler. The macro expands; rustc refuses, so this pins rustc's rendering.
//
// Positive control: compile_pass/route_headers_full_convention.rs, a `String`
// and an `Option<String>` header argument.
use charpente::http::ApiError;
use charpente::{Tx, route};

#[route(POST "/hooks/deliveries", public, headers(attempt = "X-Attempt"))]
fn delivery(tx: &mut Tx, attempt: u64) -> Result<(), ApiError> {
    let _ = (tx, attempt);
    Ok(())
}

fn main() {}
