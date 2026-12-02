// A read creates and accepts nothing, so a GET answers 200 (spec §4):
// `status = 201` or `status = 202` there is a declaration no answer could
// honour, and is refused at the value. One route per refused status, since
// the text quotes the value written. `status = 200` on a GET compiles: it is
// redundant, not wrong.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `read_note`,
// a GET with `status = 200` written out.
use charpente::route;

#[route(GET "/notes/:id", public, status = 201)]
fn get_note(tx: &mut charpente::Tx, id: String) -> Result<String, charpente::http::ApiError> {
    let _ = tx;
    Ok(id)
}

#[route(GET "/notes/:id/text", public, status = 202)]
fn note_text(tx: &mut charpente::Tx, id: String) -> Result<String, charpente::http::ApiError> {
    let _ = tx;
    Ok(id)
}

fn main() {}
