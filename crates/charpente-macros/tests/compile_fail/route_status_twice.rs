// A route answers one success status. A second `status` is a typo or a bad
// merge, and keeping either silently would answer a status the author may
// not have meant: refused, like every other repeated flag.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `create_note`,
// this route with `status` written once.
use charpente::route;

#[route(POST "/notes", public, status = 201, status = 202)]
fn create_note(tx: &mut charpente::Tx) -> Result<(), charpente::http::ApiError> {
    let _ = tx;
    Ok(())
}

fn main() {}
