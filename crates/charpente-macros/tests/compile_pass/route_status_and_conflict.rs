// `status = 200 | 201 | 202` and the error type `Conflict<C>` in every place
// the argument convention allows them (spec §4): a 201 with a body, a 202
// with `ctx`, `status = 200` written out on a write, a GET and a stream (a
// redundant 200 is not a mistake, ruling R3), a `Conflict<String>`, a
// `Conflict` of an enum with a unit and a struct variant, a GET that can
// conflict, a conflict beside `headers(…)` and a `RawBody`, a conflict on a
// `cross_tenant` route that takes `cap`, and both error types written as full
// paths. trybuild runs `main`, so its assertions on each emitted `Route` are
// part of the pin.
//
// The positive control for every compile_fail/route_status_*.rs,
// route_error_type_*.rs and route_conflict_*.rs case.
use charpente::http::{ApiError, Conflict, Ctx, Cursor, RawBody, Route, RouteDef, Subscription};
use charpente::wire::{TypeRegistry, TypeSchema, WireU64};
use charpente::{CrossTenant, Tx, Wire, event, route};

#[derive(Wire, serde::Serialize, serde::Deserialize)]
struct NoteBody {
    text: String,
}

#[derive(Wire, serde::Serialize)]
enum Locked {
    Locked,
    Held { by: String },
}

#[event(global)]
struct NoteAdded {
    n: WireU64,
}

#[route(POST "/notes", auth, status = 201)]
fn create_note(tx: &mut Tx, body: NoteBody) -> Result<String, ApiError> {
    let _ = tx;
    Ok(body.text)
}

#[route(POST "/notes/:id/export", auth, status = 202)]
fn export_note(tx: &mut Tx, id: String, ctx: &Ctx) -> Result<String, ApiError> {
    let _ = (tx, ctx);
    Ok(id)
}

#[route(PUT "/notes/:id", auth, status = 200)]
fn replace_note(tx: &mut Tx, id: String, body: NoteBody) -> Result<String, ApiError> {
    let _ = (tx, body);
    Ok(id)
}

#[route(GET "/notes/:id/text", public, status = 200)]
fn read_note(tx: &mut Tx, id: String) -> Result<String, ApiError> {
    let _ = tx;
    Ok(id)
}

#[route(SSE "/feed", public, emits(NoteAdded), status = 200)]
fn feed(tx: &mut Tx, ctx: &Ctx, cursor: Option<Cursor>) -> Result<Subscription, ApiError> {
    let _ = (tx, ctx);
    Ok(Subscription::of::<NoteAdded>().cursor(cursor))
}

#[route(POST "/notes/:id/title", auth)]
fn retitle_note(tx: &mut Tx, id: String, body: NoteBody) -> Result<String, Conflict<String>> {
    let _ = tx;
    if body.text.is_empty() {
        return Err(Conflict::Refused(format!("note {id} keeps its title")));
    }
    Ok(body.text)
}

#[route(POST "/notes/:id/archive", auth, status = 202)]
fn archive_note(tx: &mut Tx, id: String) -> Result<String, Conflict<Locked>> {
    let _ = tx;
    match id.as_str() {
        "locked" => Err(Conflict::Refused(Locked::Locked)),
        "held" => Err(Conflict::Refused(Locked::Held { by: id })),
        "gone" => Err(Conflict::Api(ApiError::NotFound)),
        _ => Ok(id),
    }
}

#[route(GET "/notes/:id/lock", public)]
fn note_lock(tx: &mut Tx, id: String) -> Result<String, Conflict<Locked>> {
    let _ = tx;
    Err(Conflict::Refused(Locked::Held { by: id }))
}

#[route(POST "/hooks/notes", public, headers(sig = "X-Signature"))]
fn note_hook(tx: &mut Tx, sig: String, body: RawBody) -> Result<String, Conflict<Locked>> {
    let _ = (tx, body.bytes());
    Ok(sig)
}

#[route(POST "/admin/notes/:id/purge", auth, cross_tenant, status = 202)]
fn purge_note(
    tx: &mut Tx,
    id: String,
    cap: &CrossTenant,
    ctx: &Ctx,
) -> Result<String, Conflict<Locked>> {
    let _ = (tx, cap, ctx);
    Ok(id)
}

#[route(POST "/notes/:id/pin", auth, status = 201)]
fn pin_note(tx: &mut Tx, id: String) -> Result<String, ::charpente::http::Conflict<Locked>> {
    let _ = tx;
    Ok(id)
}

#[route(GET "/notes/:id", public)]
fn fetch_note(tx: &mut Tx, id: String) -> Result<String, charpente::http::ApiError> {
    let _ = tx;
    Ok(id)
}

fn conflict_of(route: &Route) -> Option<TypeSchema> {
    route.conflict.map(|schema| schema())
}

fn main() {
    let locked = Some(TypeSchema::Ref("Locked"));
    for (route, status, conflict) in [
        (create_note::route(), 201, None),
        (export_note::route(), 202, None),
        (replace_note::route(), 200, None),
        (read_note::route(), 200, None),
        (feed::route(), 200, None),
        (retitle_note::route(), 200, Some(TypeSchema::String)),
        (archive_note::route(), 202, locked.clone()),
        (note_lock::route(), 200, locked.clone()),
        (note_hook::route(), 200, locked.clone()),
        (purge_note::route(), 202, locked.clone()),
        (pin_note::route(), 201, locked.clone()),
        (fetch_note::route(), 200, None),
    ] {
        assert_eq!(route.status, status, "{}", route.name);
        assert_eq!(conflict_of(&route), conflict, "{}", route.name);
        assert_eq!(
            (route.error)(),
            TypeSchema::Ref("ApiError"),
            "{}",
            route.name
        );
        let mut reg = TypeRegistry::default();
        (route.register_types)(&mut reg);
        let names: Vec<&str> = reg.into_sorted().iter().map(|t| t.name).collect();
        assert!(names.contains(&"ApiError"), "{}: {names:?}", route.name);
        assert_eq!(
            names.contains(&"Locked"),
            conflict.is_some_and(|c| c == TypeSchema::Ref("Locked")),
            "{}: {names:?}",
            route.name
        );
    }
}
