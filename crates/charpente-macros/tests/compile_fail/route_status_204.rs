// A #[route] answers its handler's value as JSON, so its success status is
// one that carries a body: 200, 201 or 202 (spec §4). 204 is the likeliest
// slip, and it is refused naming the three, at the value.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `create_note`,
// this route with `status = 201`.
use charpente::route;

#[route(DELETE "/notes/:id", public, status = 204)]
fn delete_note(tx: &mut charpente::Tx, id: String) -> Result<(), charpente::http::ApiError> {
    let _ = (tx, id);
    Ok(())
}

fn main() {}
