// An argument may take any name the convention leaves free, including the
// ones the glue `#[route]` emits might have used for itself: header bindings
// named `body` and `request`, :params named `request` and `captures`, and a
// JSON body named `out`. The glue's own names carry a `__charpente_` prefix,
// so none of these shadows one. Before the prefix, each of these routes was
// rustc's E0308 at the `#[route]` line, a type error naming no contract.
// `tx`, `cap` and `ctx` stay reserved (compile_fail/route_headers_reserved_arg.rs).
// crates/charpente/tests/http.rs's `glue_names_never_shadow_an_argument`
// checks that each value reaches its own argument.
use charpente::http::{ApiError, Ctx, Cursor, RawBody, Subscription};
use charpente::wire::WireU64;
use charpente::{Tx, Wire, event, route};

#[derive(Wire, serde::Deserialize)]
struct Note {
    text: String,
}

#[event(global)]
struct Ping {
    n: WireU64,
}

#[route(POST "/hooks/:captures", public, headers(body = "X-Body", request = "X-Request"))]
fn hook(
    tx: &mut Tx,
    captures: String,
    body: String,
    request: Option<String>,
    out: Note,
) -> Result<(), ApiError> {
    let _ = (tx, captures, body, request, out.text);
    Ok(())
}

#[route(PUT "/blobs/:request/:id", public, headers(captures = "X-Captures"))]
fn blob(
    tx: &mut Tx,
    request: String,
    id: String,
    captures: String,
    body: RawBody,
) -> Result<(), ApiError> {
    let _ = (tx, request, id, captures, body.into_bytes());
    Ok(())
}

#[route(SSE "/feeds/:captures/:cursor_from", public)]
fn feed(
    tx: &mut Tx,
    captures: String,
    cursor_from: String,
    ctx: &Ctx,
    cursor: Option<Cursor>,
) -> Result<Subscription, ApiError> {
    let _ = (tx, captures, cursor_from, ctx);
    Ok(Subscription::of::<Ping>().cursor(cursor))
}

fn main() {}
