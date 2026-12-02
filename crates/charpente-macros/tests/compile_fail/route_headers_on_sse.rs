// A stream route's handler shape is fixed (its :params, `ctx`, `cursor`), and
// nothing reads a declared header on its path, so `headers(…)` there would be
// a declaration the platform drops: refused by name.
//
// Positive control: compile_pass/route_headers_full_convention.rs's `ping`,
// a GET that reads a header.
use charpente::{event, route};

#[event(global)]
struct NoteAdded {
    n: charpente::wire::WireU64,
}

#[route(SSE "/feed", public, emits(NoteAdded), headers(trace = "X-Trace"))]
fn feed(
    tx: &mut charpente::Tx,
    ctx: &charpente::http::Ctx,
    cursor: Option<charpente::http::Cursor>,
) -> Result<charpente::http::Subscription, charpente::http::ApiError> {
    let _ = (tx, ctx);
    Ok(charpente::http::Subscription::of::<NoteAdded>().cursor(cursor))
}

fn main() {}
