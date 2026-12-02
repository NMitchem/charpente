// `Conflict` takes one type argument, the body of the route's typed 409
// (spec §4). Two, or none, names no body `describe` could list: refused,
// naming the form. One route per shape.
//
// Positive control: compile_pass/route_status_and_conflict.rs's
// `archive_note`, a `Conflict<Locked>`.
use charpente::route;

#[route(POST "/notes/:id/archive", public)]
fn archive_note(
    tx: &mut charpente::Tx,
    id: String,
) -> Result<String, charpente::http::Conflict<String, String>> {
    let _ = tx;
    Ok(id)
}

#[route(POST "/notes/:id/lock", public)]
fn lock_note(tx: &mut charpente::Tx, id: String) -> Result<String, charpente::http::Conflict> {
    let _ = tx;
    Ok(id)
}

fn main() {}
