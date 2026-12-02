// The arity refusal on a route that declares headers: it counts the bound
// headers beside the :params, and says where each goes. Here `trace` is
// declared and has no argument. (A route that declares no header keeps the
// old text: route_arguments_one_per_param.rs.)
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`, with
// an argument for each bound header.
use charpente::route;

#[route(POST "/hooks/:id", public, headers(sig = "X-Signature", trace = "X-Trace"))]
fn delivery(
    tx: &mut charpente::Tx,
    id: String,
    sig: String,
) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, id, sig);
    Ok(())
}

fn main() {}
