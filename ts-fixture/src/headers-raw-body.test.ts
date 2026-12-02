// A route's declared headers and raw body reach `fetch` as the caller passed
// them (GUIDE §14). Only the request half is under test here, so the stubbed
// reply is the `WireU64` document serde writes for 3, not a `samples.ts`
// specimen: nothing below reads it.

import { test } from "node:test";
import * as assert from "node:assert/strict";
import { Api } from "./generated/client";
import { createCustomerBody } from "./generated/samples";
import { stubJsonResponse } from "./testing/fetch-stub";

const api = () => new Api("http://fixture.invalid");

test("a raw body reaches fetch as the same object, its bytes unchanged", async () => {
  const { restore, calls } = stubJsonResponse("3");
  try {
    const body = Uint8Array.of(0xff, 0x00, 0x7b);
    await api().receiveDelivery("sig-1", undefined, body);
    assert.equal(calls[0]!.body, body);
    assert.deepEqual(Array.from(body), [0xff, 0x00, 0x7b]);
  } finally {
    restore();
  }
});

test("a raw string body is sent as given, not encoded as JSON again", async () => {
  const { restore, calls } = stubJsonResponse("3");
  try {
    const text = '{"id":"evt_1"}';
    await api().receiveDelivery("sig-1", "application/json", text);
    assert.equal(calls[0]!.body, text);
  } finally {
    restore();
  }
});

test("the signature is sent as x-signature, with no content-type of the client's own", async () => {
  const { restore, calls } = stubJsonResponse("3");
  try {
    await api().receiveDelivery("sig-1", undefined, Uint8Array.of(1));
    assert.equal(calls[0]!.headers["x-signature"], "sig-1");
    assert.equal(calls[0]!.headers["content-type"], undefined);
    assert.equal(calls[0]!.headers["idempotency-key"], undefined);
    assert.deepEqual(Object.keys(calls[0]!.headers), ["x-signature"]);
  } finally {
    restore();
  }
});

test("a declared content-type is sent as given", async () => {
  const { restore, calls } = stubJsonResponse("3");
  try {
    await api().receiveDelivery("sig-2", "application/octet-stream", Uint8Array.of(1));
    assert.equal(calls[0]!.headers["content-type"], "application/octet-stream");
    assert.equal(calls[0]!.headers["x-signature"], "sig-2");
    assert.equal(calls[0]!.headers["idempotency-key"], undefined);
    assert.deepEqual(Object.keys(calls[0]!.headers).sort(), ["content-type", "x-signature"]);
  } finally {
    restore();
  }
});

test("an intent header left undefined is minted, 32 lowercase hex characters", async () => {
  const { restore, calls } = stubJsonResponse("3");
  try {
    await api().keyedNote(undefined, createCustomerBody);
    assert.ok(/^[0-9a-f]{32}$/.test(calls[0]!.headers["idempotency-key"] ?? ""));
    assert.equal(calls[0]!.headers["content-type"], "application/json");
    assert.equal(calls[0]!.body, JSON.stringify(createCustomerBody));
  } finally {
    restore();
  }
});

test("an intent header that is passed is sent exactly, once", async () => {
  const { restore, calls } = stubJsonResponse("3");
  try {
    await api().keyedNote("k1", createCustomerBody);
    assert.equal(calls[0]!.headers["idempotency-key"], "k1");
    assert.equal(calls[0]!.headers["content-type"], "application/json");
    assert.deepEqual(Object.keys(calls[0]!.headers).sort(), ["content-type", "idempotency-key"]);
  } finally {
    restore();
  }
});

// No fixture route sends a JSON body under a declared `Content-Type`, so the
// order `request` merges headers in is checked by calling it directly.
class Probe extends Api {
  send(contentType: string | undefined) {
    return this.request<unknown, unknown>("POST", "/probe", { a: 1 }, undefined, {
      "content-type": contentType,
    });
  }
}

test("a declared content-type replaces the JSON default; an undefined one leaves it", async () => {
  const { restore, calls } = stubJsonResponse(null);
  try {
    await new Probe("http://fixture.invalid").send("application/merge-patch+json");
    await new Probe("http://fixture.invalid").send(undefined);
    assert.equal(calls[0]!.headers["content-type"], "application/merge-patch+json");
    assert.equal(calls[1]!.headers["content-type"], "application/json");
  } finally {
    restore();
  }
});
