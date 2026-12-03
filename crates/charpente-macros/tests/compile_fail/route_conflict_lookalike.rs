// An app type that happens to be named `Conflict` passes the macro's reading
// of the name, and is then refused by the glue, which pins the handler's
// result to `charpente::http::Conflict<C>` itself (spec §4), as
// route_error_type_lookalike.rs pins `ApiError`. Without that pin the glue
// would answer a 409 from a type the platform never built. The look-alike
// has the platform's two variants, and its conflict body is `Wire`, so the
// only error left is the pin's.
//
// Positive control: compile_pass/route_status_and_conflict.rs's
// `retitle_note`, whose error type is `charpente::http::Conflict<String>`.
use charpente::http::ApiError;
use charpente::route;

enum Conflict<C> {
    Refused(C),
    Api(ApiError),
}

#[route(POST "/notes/:id/title", public)]
fn retitle_note(tx: &mut charpente::Tx, id: String) -> Result<String, Conflict<String>> {
    let _ = tx;
    match id.as_str() {
        "locked" => Err(Conflict::Refused(format!("note {id} keeps its title"))),
        "gone" => Err(Conflict::Api(ApiError::NotFound)),
        _ => Ok(id),
    }
}

fn main() {}
