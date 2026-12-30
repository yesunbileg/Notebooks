import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import test from "node:test";

const nblm = readFileSync(new URL("../notebooklm.mjs", import.meta.url), "utf8");
const pub = readFileSync(new URL("../publish.mjs", import.meta.url), "utf8");
const docs = readFileSync(new URL("../docs.mjs", import.meta.url), "utf8");

test("notebooklm.mjs enforces strict ownership, idempotent add-doc, and summ-rollover", () => {
  assert.doesNotMatch(nblm, /isOwnedTitle/);
  assert.match(nblm, /ownedSet\.has\(s\.id\)/);
  assert.match(nblm, /requireOwned: Array\.isArray\(state\.ownedSourceIds\)/);
  assert.match(nblm, /nb\.sources\.find\(\(s\) => s\.docId === docId\)/);
  assert.match(nblm, /alreadyExisted: true/);
  assert.match(nblm, /mode === "summ-rollover"/);
  assert.match(nblm, /COVERAGE LEDGER/);
  assert.match(nblm, /"Summ of " \+ oldTitle/);
  assert.match(nblm, /MAX_SOURCES = 50/);
  assert.match(nblm, /RESERVED_SLOTS = 2/);
  assert.match(nblm, /splitOversizedBlock/);
  assert.match(nblm, /totalNeeded > MAX_SOURCES/);
  assert.match(nblm, /exactMatch/);
});

test("publish.mjs reconciles compacted sources, tracks receipts, and never deletes user sources", () => {
  assert.match(pub, /google-receipts/);
  assert.match(pub, /google-source-compacted/);
  assert.match(pub, /google-rollover-verified/);
  assert.match(pub, /needsRollover: true/);
  assert.match(pub, /receipts\.sources\[srcReceiptKey\]/);
  assert.match(pub, /visitedRollovers/);
  assert.match(pub, /coveredInPriorRollover/);
  assert.match(pub, /manifest\?\.version !== 1/);
  assert.doesNotMatch(pub, /delete-source/);
});

test("notebooklm.mjs validates memory hashes, schemas, and non-empty contains-pack", () => {
  assert.match(nblm, /Memory part hash mismatch/);
  assert.match(nblm, /Unexpected notebook schema from rLM1Ne/);
  assert.match(nblm, /Unexpected list schema from wXbhsf/);
  assert.match(nblm, /needle\.length > 0 && stripWs\(fullText\)\.includes\(needle\)/);
});

test("publish.mjs preflights before any remote call and populates coveredInPriorRollover on followRollover", () => {
  const preflightIdx = pub.indexOf('host("google-preflight")');
  const nbGetIdx = pub.indexOf('nblmOp: "get"');
  const createDocIdx = pub.indexOf("createEmptyDoc()");
  assert.ok(preflightIdx > 0, "google-preflight missing");
  assert.ok(preflightIdx < nbGetIdx, "google-preflight must run before nblmOp get");
  assert.ok(preflightIdx < createDocIdx, "google-preflight must run before createEmptyDoc");
  assert.match(pub, /Pack integrity mismatch/);
  assert.match(pub, /Duplicate pack hash in manifest/);
  assert.match(pub, /NotebookLM destination identity mismatch/);
  assert.match(pub, /const itemPreflight = host\("google-preflight"/);
  assert.match(pub, /if \(s\.notebook_id === prevNb && s\.verified\) coveredInPriorRollover\.add\(s\.sha256\)/);
});

test("docs.mjs runs google-plan before reading the direct model and verifies account pid", () => {
  const planIdx = docs.indexOf('host("google-plan")');
  const modelIdx = docs.indexOf("await model()");
  assert.ok(planIdx > 0 && modelIdx > 0 && planIdx < modelIdx, "google-plan must run before model()");
  assert.match(docs, /if \(!chunks\.length\) throw Error\("Missing model"\)/);
  assert.match(docs, /docs-pid/);
  assert.match(docs, /google-verified/);
});

test("publication modules cannot fall back to browser traffic", async () => {
  for (const code of [nblm,pub,docs]) assert.doesNotMatch(code,/newPage\(|\.evaluate\(|window\.|page\.goto\(/);
  const {directSession} = await import("../direct.mjs");
  let calls=0;
  const client=directSession({account:"1".repeat(21),notebook:async()=>{},document:async()=>{},authorizedFetch:async()=>{calls++;throw Error("private");}});
  await assert.rejects(client.request("https://invalid.example/document/u/0/create",{method:"GET"}),/Invalid Google request/);
  assert.equal(calls,0);
  await assert.rejects(client.request("https://docs.google.com/document/u/0/create",{method:"GET"}),/^Error: Direct Google HTTP request failed$/);
  assert.equal(calls,1);
});
