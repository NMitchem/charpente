// An SSE route's return type is fixed, `Result<Subscription, ApiError>`: a
// stream has no single answer to refuse with a typed 409, so `Conflict<C>`
// there is refused by the text every other SSE error type gets (spec §4).
//
// Positive control: compile_pass/route_emits_on_sse.rs, whose routes return
// `Result<Subscription, ApiError>`.
use charpente::route;

#[route(SSE "/feed", public)]
fn feed(
    tx: &mut charpente::Tx,
    ctx: &charpente::http::Ctx,
    cursor: Option<charpente::http::Cursor>,
) -> Result<charpente::http::Subscription, charpente::http::Conflict<String>> {
    let _ = (tx, ctx, cursor);
    unimplemented!()
}

fn main() {}
