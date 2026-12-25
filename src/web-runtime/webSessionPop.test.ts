export {};
const testModule: string = "node:test";
const assertModule: string = "node:assert/strict";
const { test } = (await import(testModule)) as {
  test(name: string, fn: () => Promise<void> | void): Promise<void>;
};
const assert = (await import(assertModule)).default as {
  equal(actual: unknown, expected: unknown, message?: string): void;
  ok(value: unknown, message?: string): void;
};

import {
  buildWebSessionPopHeaders,
  calibrateWebServerClockFromEpochMs,
  calibrateWebServerClockFromHttpDate,
  estimatedWebServerNowMs,
  resetWebSessionPopStateForTests,
} from "./webSessionPop.ts";

function base64urlDecode(s: string): Uint8Array {
  const pad = s.length % 4 === 0 ? "" : "=".repeat(4 - (s.length % 4));
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/") + pad;
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

test("WebCrypto non-extractable ES256 DPoP builds wire-compatible token & bind envelope", async () => {
  resetWebSessionPopStateForTests();
  const hdrs1 = await buildWebSessionPopHeaders("post", "/v1/auth/login", null, true);
  assert.ok(hdrs1, "SubtleCrypto P-256 should produce headers in modern runtime");
  if (!hdrs1) throw new Error("missing hdrs1");
  assert.equal(hdrs1.jkt.length, 32);
  assert.ok(hdrs1.bind, "bind envelope should be emitted when includeBind=true");
  if (!hdrs1.bind) throw new Error("missing hdrs1.bind");

  const parts = hdrs1.dpop.split(".");
  assert.equal(parts.length, 6);
  assert.equal(parts[0], "v1");
  assert.equal(parts[1], "es256");
  const pk = base64urlDecode(parts[4]!);
  const sig = base64urlDecode(parts[5]!);
  assert.equal(pk.length, 65, "P-256 uncompressed SEC1 pubkey must be 65 bytes");
  assert.equal(pk[0], 0x04);
  assert.equal(sig.length, 64, "WebCrypto ECDSA P1363 signature must be 64 bytes");

  const bindObj = JSON.parse(new TextDecoder().decode(base64urlDecode(hdrs1.bind))) as {
    alg: string;
    jkt: string;
    os: string;
    arch: string;
    hw_fp?: string;
    hw_summary?: string;
  };
  assert.equal(bindObj.alg, "ES256");
  assert.equal(bindObj.jkt, hdrs1.jkt);
  assert.equal(bindObj.os, "web");
  assert.equal(bindObj.arch, "wasm32");
  assert.ok(hdrs1.hwFp.startsWith("hfp1w_") && hdrs1.hwFp.length === 54);
  assert.equal(bindObj.hw_fp, hdrs1.hwFp);

  // Reuses same cached non-extractable keypair across requests while rotating jti
  const hdrs2 = await buildWebSessionPopHeaders("GET", "/v1/mesh/relay/nodes", "tok-123", false);
  assert.ok(hdrs2);
  if (!hdrs2) throw new Error("missing hdrs2");
  assert.equal(hdrs2.jkt, hdrs1.jkt);
  assert.equal(hdrs2.bind, undefined);
  assert.ok(hdrs2.dpop.split(".")[3] !== parts[3]);
});

test("Server clock calibration adjusts estimatedWebServerNowMs from HTTP Date and epoch ms", () => {
  resetWebSessionPopStateForTests();
  const futureEpoch = Date.now() + 90_000;
  calibrateWebServerClockFromEpochMs(futureEpoch);
  const est = estimatedWebServerNowMs();
  assert.ok(est >= futureEpoch - 2000 && est <= futureEpoch + 2000);

  const pastDate = new Date(Date.now() - 45_000).toUTCString();
  calibrateWebServerClockFromHttpDate(pastDate);
  const est2 = estimatedWebServerNowMs();
  assert.ok(Math.abs(est2 - (Date.now() - 45_000)) < 2500);
});
