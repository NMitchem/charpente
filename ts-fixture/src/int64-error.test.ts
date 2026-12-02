// Exit criterion 5 (chunk-b1b-brief.md): an `Int64` in a failure body must
// revive the same way a response position does. `withdrawInvoice` can refuse
// with a typed 409, `Conflict<LimitExceeded>`, so its error is
// `ApiError | Conflict<LimitExceeded>` and its generated method revives
// `LimitExceeded` under `"conflict" in __r.error`
// (crates/charpente-tsgen/src/routes.rs). An error-position `Int64` that never
// revived would be a real gap these tests close, not a decorative mirror of
// int64.test.ts.
//
// The conflict body wraps `limitExceeded` (generated/samples.ts), a real
// serde_json document for `LimitExceeded { max_cents: WireI64 }`, in the
// `{"conflict": …}` envelope a running server answers it in
// (`charpente::http::conflict_response`, pinned by crates/charpente/tests/
// http.rs). The second test is the platform's own 409 on the same route: the
// `conflict` key, never the status, is what tells the two apart.

import { test } from "node:test";
import * as assert from "node:assert/strict";
import { Api } from "./generated/client";
import type { InvoiceId } from "./generated/client";
import { limitExceeded } from "./generated/samples";
import { stubJsonResponse } from "./testing/fetch-stub";

test("a conflict narrows to Conflict and its Int64 is revived", async () => {
  const { restore } = stubJsonResponse({ conflict: limitExceeded }, 409);
  try {
    const api = new Api("http://fixture.invalid");
    const r = await api.withdrawInvoice("invoice-1" as InvoiceId);
    assert.ok(!r.ok && r.status === 409 && "conflict" in r.error);
    if (r.ok || !("conflict" in r.error)) throw new Error("unreachable: asserted above");

    // `maxCents` is declared `bigint` on `LimitExceeded`, and the stub sent
    // it as the decimal string "9007199254740993" (2^53 + 1, which no
    // `number` holds). Strict equality with a bigint literal holds only for
    // a revived bigint: the unrevived string, or a `Number` of it, is not
    // `===` to 9007199254740993n.
    assert.ok(r.error.conflict.maxCents === 9007199254740993n);
    assert.equal(r.error.conflict.maxCents * 2n, 18014398509481986n);
  } finally {
    restore();
  }
});

test("a platform 409 on the same route narrows to ApiError", async () => {
  const { restore } = stubJsonResponse(
    {
      error:
        "Idempotency-Key `k1` shares a record slot with another request's id: send this request under a new Idempotency-Key.",
    },
    409,
  );
  try {
    const api = new Api("http://fixture.invalid");
    const r = await api.withdrawInvoice("invoice-1" as InvoiceId, "k1");
    assert.ok(!r.ok && r.status === 409);
    if (r.ok) throw new Error("unreachable: asserted above");
    assert.ok(!("conflict" in r.error) && typeof r.error.error === "string");
  } finally {
    restore();
  }
});
