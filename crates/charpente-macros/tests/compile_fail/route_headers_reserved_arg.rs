// `tx`, `cap` and `ctx` already mean something in the argument convention: a
// header bound to one of them would make the handler's argument list
// ambiguous. Refused, naming the three.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`,
// headers bound to names the convention leaves free.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers(ctx = "X-Context"))]
fn delivery(tx: &mut charpente::Tx, ctx: String) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, ctx);
    Ok(())
}

fn main() {}
