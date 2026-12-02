// A declared header arrives in the argument it is bound to, in its position
// after the :params, checked by name as a :param is. `signature` where `sig`
// is bound would leave the binding naming an argument that does not exist.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`, its
// header arguments named as bound.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers(sig = "X-Signature"))]
fn delivery(
    tx: &mut charpente::Tx,
    signature: String,
) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, signature);
    Ok(())
}

fn main() {}
