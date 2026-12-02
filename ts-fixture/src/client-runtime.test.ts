// Proves the harness itself: `fetch-stub.ts` + the real `Api` client + real
// `generated/samples.ts` documents, exercised end to end, expected to stay
// GREEN. This is what chunk-b0-brief.md means by "a separate trivially-true
// [test], alongside" the RED Int64 test — except bound to real samples rather
// than a throwaway assertion, so a broken stub (not a broken client) is also
// caught here rather than surfacing as a confusing failure in int64.test.ts.
//
// Neither of the first two tests does bigint arithmetic, so neither observes
// the Int64 gap int64.test.ts (request path) and int64-sse.test.ts (stream
// path) pin — those two do the arithmetic that only a real bigint survives.
// What the SSE round trip below adds is the CONVERSION at the boundary:
// `amount_cents` comes off the wire as a decimal string and must reach the
// caller as `BigInt(that)`, so it is compared against the sample's own value
// converted, never against the raw literal (which is what it was before
// chunk B1c revived this path, and what would silently be true again if the
// revive were dropped).
//
// The JSON round trip also asserts on the stub's recorded call (`calls[0]`) —
// proof that request-body capture itself works, on a real body
// (`createCustomerBody`), not just that responses can be served.
//
// The four tests after that are behavioural oracles for the two terminal
// frames `charpente.reshaped` and `charpente.error` add (payload-shapes spec
// §3, amendment A6): each pins that the frame ends the stream by name, typed
// as the matching `StreamEnd` member, with nothing delivered after it — and
// the two error-frame tests (one on a declared route, one on `rawFeed`,
// which is undeclared) additionally pin that the frame's absent `id:` line
// never reaches a cursor-storing callback, on either route shape.

import { test } from "node:test";
import * as assert from "node:assert/strict";
import { Api, CursorRefused } from "./generated/client";
import type { CustomerId, StreamEnd } from "./generated/client";
import {
  createCustomerBody,
  customerView,
  invoicePaid,
  invoiceVoided,
} from "./generated/samples";
import { stubJsonResponse, stubSseResponse } from "./testing/fetch-stub";

// `onOpen` is where a re-sync reads (GUIDE §11): the server has fixed the
// stream's start, so a read sent from there is served after it. It must fire
// once, before any frame, and never for a subscribe the server refused.
test("onOpen fires once, after the subscribe is accepted and before any frame", async () => {
  const { restore } = stubSseResponse([
    { event: "invoice_paid", data: invoicePaid },
    { event: "invoice_voided", data: invoiceVoided },
  ]);
  const order: string[] = [];
  try {
    await new Api("http://fixture.invalid").feed({
      onOpen: () => {
        order.push("open");
      },
      onEvent: (ev) => {
        order.push(ev.event);
      },
      onEnd: (end) => {
        order.push(end.kind);
      },
    });
  } finally {
    restore();
  }
  assert.deepEqual(order, ["open", "invoice_paid", "invoice_voided", "closed"]);
});

// The order a re-sync APPLIES things in, not only the order it sends them
// (D4 round 3, review I2). `onOpen` returns at once and frames dispatch as they
// arrive, so a frame, and even `onEnd`, can reach the caller before a read
// started in `onOpen` returns. Here the read was served before the invoice was
// paid and voided; only its frames carry those changes. A client that installs
// the read when it arrives overwrites both; one that holds the frames until the
// read is installed, then applies them over it in order, ends current.
test("frames that beat the re-sync's read must be held and applied over it", async () => {
  const { restore } = stubSseResponse([
    { event: "invoice_paid", data: invoicePaid },
    { event: "invoice_voided", data: invoiceVoided },
  ]);
  const arrived: string[] = [];
  const status = (ev: { event: string }) => (ev.event === "invoice_paid" ? "paid" : "voided");
  let naive = "unknown";
  let held = "unknown";
  let installed = false;
  const pending: string[] = [];
  let read: Promise<void> | undefined;
  try {
    await new Api("http://fixture.invalid").feed({
      onOpen: () => {
        read = new Promise<void>((resolve) => setTimeout(resolve, 5)).then(() => {
          arrived.push("read");
          naive = "open";
          held = "open";
          for (const s of pending) held = s;
          installed = true;
        });
      },
      onEvent: (ev) => {
        arrived.push(ev.event);
        naive = status(ev);
        if (installed) held = status(ev);
        else pending.push(status(ev));
      },
      onEnd: (end) => {
        arrived.push(end.kind);
      },
    });
    await read;
  } finally {
    restore();
  }
  assert.deepEqual(arrived, ["invoice_paid", "invoice_voided", "closed", "read"]);
  assert.equal(naive, "open", "installing the read on arrival overwrites both changes");
  assert.equal(held, "voided");
});

test("a refused cursor never fires onOpen, and names the subscribe-first re-sync", async () => {
  const { restore } = stubJsonResponse(
    { error: "cursor 1.0 is below this node's retention floor 8" },
    409,
  );
  let opened = false;
  let refused: unknown;
  try {
    await new Api("http://fixture.invalid").feed({
      cursor: "1.0",
      onOpen: () => {
        opened = true;
      },
      onEvent: () => {},
      onEnd: () => {},
    });
  } catch (e) {
    refused = e;
  } finally {
    restore();
  }
  assert.equal(opened, false);
  if (!(refused instanceof CursorRefused)) throw new Error("expected CursorRefused: " + String(refused));
  assert.ok(
    refused.message.endsWith(
      "Reconnect without a cursor, wait for the stream to open (onOpen), then read current " +
        "state from the same node, holding every frame that arrives until that read is " +
        "installed and then applying the held frames and every later one over it in order, " +
        "idempotently.",
    ),
    refused.message,
  );
});

test("JSON round trip: a real sample document survives request()", async () => {
  const { restore, calls } = stubJsonResponse(customerView);
  try {
    const api = new Api("http://fixture.invalid");
    const result = await api.createCustomer(
      "c-1" as CustomerId,
      createCustomerBody,
    );
    assert.equal(result.ok, true);
    if (!result.ok) throw new Error("unreachable: stub always returns 200");
    assert.equal(result.data.id, customerView.id);
    assert.equal(result.data.displayName, customerView.displayName);
    assert.equal(result.data.emailAddress, customerView.emailAddress);
    assert.equal(result.data.status, customerView.status);

    // The stub captured what `request()` actually sent — proof the capture
    // itself works, on a real request body.
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, "POST");
    assert.deepEqual(
      JSON.parse(calls[0].body as string),
      createCustomerBody,
    );
  } finally {
    restore();
  }
});

test("a failure carries its status", async () => {
  const { restore } = stubJsonResponse({ error: "not found" }, 404);
  try {
    const r = await new Api("http://fixture.invalid").createCustomer(
      "c-1" as CustomerId,
      createCustomerBody,
    );
    assert.equal(r.ok, false);
    if (r.ok) throw new Error("unreachable: the stub answered 404");
    assert.equal(r.status, 404);
    assert.equal(r.error.error, "not found");
  } finally {
    restore();
  }
});

test("SSE round trip: real sample frames dispatch through stream()", async () => {
  const { restore } = stubSseResponse([
    { event: "invoice_paid", data: invoicePaid },
    { event: "invoice_voided", data: invoiceVoided },
  ]);
  const seen: string[] = [];
  let ended: string | undefined;
  try {
    const api = new Api("http://fixture.invalid");
    await api.feed({
      onEvent: (ev) => {
        seen.push(ev.event);
        if (ev.event === "invoice_paid") {
          assert.equal(ev.data.invoice, invoicePaid.invoice);
          assert.equal(ev.data.amount_cents, BigInt(invoicePaid.amount_cents));
        } else {
          assert.equal(ev.data.invoice, invoiceVoided.invoice);
        }
      },
      onEnd: (end) => {
        ended = end.kind;
      },
    });
  } finally {
    restore();
  }
  assert.deepEqual(seen, ["invoice_paid", "invoice_voided"]);
  assert.equal(ended, "closed");
});

test("a reshaped frame ends the stream by name, and nothing after it is delivered", async () => {
  const detail = {
    event: "invoice_paid",
    id: 1,
    fix: "reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently",
  };
  const { restore } = stubSseResponse([
    { event: "invoice_paid", data: invoicePaid, id: "0.1" },
    { event: "charpente.reshaped", data: detail, id: "1.2" },
    { event: "invoice_voided", data: invoiceVoided, id: "2.3" },
  ]);
  const seen: string[] = [];
  let ended: StreamEnd | undefined;
  try {
    await new Api("http://fixture.invalid").feed({
      onEvent: (ev) => {
        seen.push(ev.event);
      },
      onEnd: (end) => {
        ended = end;
      },
    });
  } finally {
    restore();
  }
  assert.deepEqual(seen, ["invoice_paid"]);
  assert.equal(ended?.kind, "reshaped");
  assert.deepEqual(JSON.parse((ended as { detail: string }).detail), detail);
});

// The `id` reset to "" every frame (runtime.rs) is what makes a resume
// cursor absent for `charpente.error`, which carries no `id:` line on the
// wire (spec A7). That guarantee only holds if this frame never reaches
// `onEvent`/`onUnknown` at all — a caller cannot store an id it was never
// handed a callback with. `onUnknown` below records every call it gets so
// this test can assert there are none, rather than relying on `seen`'s
// shape alone to notice a regression.
test("an error frame ends the stream by name, and nothing after it is delivered", async () => {
  const detail = { event: "invoice_paid", id: 1, error: "event invoice_paid failed JSON encoding" };
  const { restore } = stubSseResponse([
    { event: "invoice_paid", data: invoicePaid, id: "0.1" },
    { event: "charpente.error", data: detail },
    { event: "invoice_voided", data: invoiceVoided, id: "2.3" },
  ]);
  const seen: string[] = [];
  const cursors: string[] = [];
  const unknown: string[] = [];
  let ended: StreamEnd | undefined;
  try {
    await new Api("http://fixture.invalid").feed({
      onEvent: (ev, at) => {
        seen.push(ev.event);
        cursors.push(at);
      },
      onUnknown: (ev) => {
        unknown.push(ev.event);
      },
      onEnd: (end) => {
        ended = end;
      },
    });
  } finally {
    restore();
  }
  assert.deepEqual(seen, ["invoice_paid"]);
  // The empty-id guarantee restated by cursor rather than by event name: the
  // only cursor any callback ever sees is the one `invoice_paid` frame's own
  // id, never the error frame's absent one.
  assert.deepEqual(cursors, ["0.1"]);
  assert.deepEqual(unknown, []);
  assert.equal(ended?.kind, "error");
  assert.deepEqual(JSON.parse((ended as { detail: string }).detail), detail);
});

// The empty-id hazard is worst on an UNDECLARED route: `rawFeed` passes no
// `declared` map, so every frame `stream()` does not intercept by name is
// delivered straight to `onEvent` — there is no separate `onUnknown` path to
// fall into instead. A caller that stored a `charpente.error` frame's cursor
// as `""` and resubscribed with `cursor: ""` would silently tail "from now"
// rather than raise `CursorRefused` (`stream()`'s `if (opts.cursor)` reads
// `""` as absent). This proves the same branch that fixes `feed` above also
// closes that path for a route with no declaration to filter by.
test("an error frame ends an undeclared route's stream too, before onEvent ever sees it", async () => {
  const detail = { event: "invoice_paid", id: 1, error: "event invoice_paid failed JSON encoding" };
  const { restore } = stubSseResponse([
    { event: "invoice_paid", data: invoicePaid, id: "0.1" },
    { event: "charpente.error", data: detail },
    { event: "invoice_voided", data: invoiceVoided, id: "2.3" },
  ]);
  const cursors: string[] = [];
  let ended: StreamEnd | undefined;
  try {
    await new Api("http://fixture.invalid").rawFeed({
      onEvent: (_ev, at) => {
        cursors.push(at);
      },
      onEnd: (end) => {
        ended = end;
      },
    });
  } finally {
    restore();
  }
  assert.deepEqual(cursors, ["0.1"]);
  assert.ok(
    !cursors.includes(""),
    "no onEvent call may ever carry the error frame's absent cursor as \"\"",
  );
  assert.equal(ended?.kind, "error");
});
