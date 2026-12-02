// An app type that happens to be named `ApiError` passes the macro's reading
// of the name, and is then refused by the glue, which pins the handler's
// result to `charpente::http::ApiError` itself (spec §4). Without that pin
// the glue would convert the app's type and answer a body `describe` never
// listed. The look-alike is `Wire`, so the only error left is the pin's.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `fetch_note`,
// whose error type is `charpente::http::ApiError`.
use charpente::route;

#[derive(charpente::Wire, serde::Serialize)]
struct ApiError {
    error: String,
}

impl From<ApiError> for charpente::http::ApiError {
    fn from(e: ApiError) -> charpente::http::ApiError {
        charpente::http::ApiError::BadRequest(e.error)
    }
}

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut charpente::Tx, id: String) -> Result<String, ApiError> {
    let _ = tx;
    Ok(id)
}

fn main() {}
