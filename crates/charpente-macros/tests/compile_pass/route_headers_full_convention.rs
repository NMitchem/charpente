// `headers(arg = "Name", …)` and a `RawBody` body in every position of the
// argument convention at once (spec §4): `tx`, the :params in path order, the
// bound headers in declaration order, the body, `cap`, `ctx`. `h` declares
// `headers(…)` beside `intent` on a `cross_tenant` route and takes the raw
// body; `raw` takes a `RawBody` and declares no header; `ping` is a GET that
// reads a header and takes no body. trybuild runs `main`, so its assertions
// on the emitted `Route` are part of the pin.
//
// The positive control for every compile_fail/route_headers_*.rs case and
// route_header_arg_type.rs.
use charpente::http::{ApiError, Ctx, HeaderDecl, RawBody, RouteDef};
use charpente::{CrossTenant, Tx, route};

#[route(
    POST "/orgs/:org/hooks/:id",
    public,
    cross_tenant,
    intent = header("X-Event-Id"),
    headers(sig = "X-Signature", trace = "X-Trace")
)]
fn h(
    tx: &mut Tx,
    org: String,
    id: String,
    sig: String,
    trace: Option<String>,
    body: RawBody,
    cap: &CrossTenant,
    ctx: &Ctx,
) -> Result<(), ApiError> {
    let _ = (tx, org, id, sig, trace, body.bytes(), cap, ctx);
    Ok(())
}

#[route(PUT "/blobs/:id", auth)]
fn raw(tx: &mut Tx, id: String, body: RawBody) -> Result<(), ApiError> {
    let _ = (tx, id, body.into_bytes());
    Ok(())
}

#[route(GET "/ping", public, headers(trace = "X-Trace"))]
fn ping(tx: &mut Tx, trace: String) -> Result<String, ApiError> {
    let _ = tx;
    Ok(trace)
}

fn main() {
    let route = h::route();
    assert_eq!(
        route.headers,
        [
            HeaderDecl {
                name: "X-Signature",
                arg: "sig",
                required: true,
            },
            HeaderDecl {
                name: "X-Trace",
                arg: "trace",
                required: false,
            },
        ]
    );
    assert!(route.raw_body);
    assert!(route.request.is_none(), "a raw body has no JSON schema");
    assert!(route.cross_tenant);
    assert_eq!(route.intent, Some("X-Event-Id"));

    let route = raw::route();
    assert!(route.headers.is_empty());
    assert!(route.raw_body);
    assert!(route.request.is_none());

    let route = ping::route();
    assert_eq!(
        route.headers,
        [HeaderDecl {
            name: "X-Trace",
            arg: "trace",
            required: true,
        }]
    );
    assert!(!route.raw_body);
    assert!(route.request.is_none());
}
