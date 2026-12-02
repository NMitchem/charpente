// charpente reads a credential in one place, the auth ladder, which keeps
// only its hash (DESIGN §8). A handler argument bound to `Authorization`,
// `Proxy-Authorization` or `Cookie` would hand the raw credential to app code
// that the ladder never vouched for: refused by name, in any case (route.rs's
// `headers_refuses_each_credential_header_in_any_case` walks the cases).
//
// Positive control: compile_pass/route_headers_full_convention.rs's `h`,
// binding headers that carry no credential.
use charpente::route;

#[route(POST "/hooks/deliveries", public, headers(token = "Authorization"))]
fn delivery(tx: &mut charpente::Tx, token: String) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, token);
    Ok(())
}

fn main() {}
