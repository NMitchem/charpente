// A route's error type is `ApiError`, or `Conflict<C>` when it can refuse
// with a typed 409 (spec §4). An app's own error type is refused even when it
// is `Wire` and converts into `ApiError`: the glue would answer that
// conversion's `{"error": …}` envelope while `describe` listed the app type's
// own schema, so a generated client would model a body no server sends.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `archive_note`,
// this refusal declared as `Conflict<Locked>`.
use charpente::route;

#[derive(charpente::Wire, serde::Serialize)]
struct LimitExceeded {
    max_notes: String,
}

impl From<LimitExceeded> for charpente::http::ApiError {
    fn from(e: LimitExceeded) -> charpente::http::ApiError {
        charpente::http::ApiError::BadRequest(format!("limit exceeded: {}", e.max_notes))
    }
}

#[route(POST "/notes/:id/archive", public)]
fn archive_note(tx: &mut charpente::Tx, id: String) -> Result<String, LimitExceeded> {
    let _ = tx;
    Ok(id)
}

fn main() {}
