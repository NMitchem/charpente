// An SSE route registers as a GET and answers its stream with 200, so a
// declared 201 or 202 there is refused as it is on a GET (spec §4).
// `status = 200` on a stream compiles.
//
// Positive control: compile_pass/route_status_and_conflict.rs's `feed`, an
// SSE route with `status = 200` written out.
use charpente::route;

#[route(SSE "/feed", public, status = 201)]
fn feed(
    tx: &mut charpente::Tx,
    ctx: &charpente::http::Ctx,
    cursor: Option<charpente::http::Cursor>,
) -> Result<charpente::http::Subscription, charpente::http::ApiError> {
    let _ = (tx, ctx, cursor);
    unimplemented!()
}

fn main() {}
