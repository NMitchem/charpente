// `#[route]` reads the error type as written, before imports and aliases
// resolve, so a renamed import of `ApiError` is refused like any other name:
// the macro cannot tell `Refusal` from an app's own type. The text says so
// and asks for the name itself.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `fetch_note`,
// whose error type is `charpente::http::ApiError` written out.
use charpente::http::ApiError as Refusal;
use charpente::route;

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut charpente::Tx, id: String) -> Result<String, Refusal> {
    let _ = tx;
    Ok(id)
}

fn main() {
    let _ = Refusal::NotFound;
}
