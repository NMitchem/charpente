// `status` takes the number HTTP and every client already use, never a word
// (spec §4). `status = created` is refused naming the form, rather than with
// syn's generic "expected integer literal", which names no fix (hard rule 5).
//
// Positive control: compile_pass/route_status_and_conflict.rs's `create_note`,
// this route with `status = 201`.
use charpente::route;

#[route(POST "/notes", public, status = created)]
fn create_note(tx: &mut charpente::Tx) -> Result<(), charpente::http::ApiError> {
    let _ = tx;
    Ok(())
}

fn main() {}
