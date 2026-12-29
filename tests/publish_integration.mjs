import { mkdtempSync, rmSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import test from "node:test";

const bin = new URL("../target/release/notebooks", import.meta.url).pathname;
const acct = "100000000000000000001";
const sha256 = s => createHash("sha256").update(s).digest("hex");

function makeHost(root) {
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  const cli = (...args) => {
    const r = spawnSync(bin, args, { env, encoding: "utf8" });
    assert.equal(r.status, 0, r.stderr || r.stdout);
    return r.stdout;
  };
  const send = obj => {
    const b = Buffer.from(JSON.stringify({ version: 1, account: acct, ...obj }));
    const sz = Buffer.alloc(4);
    sz.writeUInt32LE(b.length);
    const r = spawnSync(bin, ["native"], { env, input: Buffer.concat([sz, b]) });
    assert.equal(r.status, 0);
    return JSON.parse(r.stdout.subarray(4).toString());
  };
  return { cli, send };
}

function setupArchiveWithPacks(root, texts) {
  const { cli, send } = makeHost(root);
  cli("setup");
  const packsDir = join(root, ".data", "packs");
  mkdirSync(packsDir, { recursive: true });
  const docs = texts.map(t => {
    const h = sha256(t);
    writeFileSync(join(packsDir, h + ".txt"), t);
    return { sha256: h, parts: ["000000000000"], utf16: t.length, words: t.split(/\s+/).filter(Boolean).length };
  });
  writeFileSync(
    join(packsDir, "manifest.json"),
    JSON.stringify({
      version: 1,
      max_sources: 50,
      reserved_slots: 2,
      usable_limit: 48,
      total_utf16: docs.reduce((n, d) => n + d.utf16, 0),
      total_words: docs.reduce((n, d) => n + d.words, 0),
      needs_rollover: docs.length >= 48,
      documents: docs,
    }),
  );
  return { cli, send, docs };
}

test("crash recovery between google-plan, google-verified, add-doc, compact, and receipt", () => {
  const root = mkdtempSync(join(tmpdir(), "nb-pub-crash-"));
  try {
    const t1 = "Pack one alpha\n",
      t2 = "Pack two beta\n";
    const { send, docs } = setupArchiveWithPacks(root, [t1, t2]);
    const [d1, d2] = docs;
    const docId1 = "doc_one_123456789012345";
    const docId2 = "doc_two_123456789012345";
    const nbId = "nb-qa-crash-1";

    // Crash A: google-plan persisted, crashed before google-verified.
    const p1 = send({ op: "google-plan", sha256: d1.sha256, document_id: docId1 });
    assert.equal(p1.ok, true);
    assert.equal(p1.verified, false);
    // Cannot bind a different Drive doc to same pack hash.
    assert.equal(send({ op: "google-plan", sha256: d1.sha256, document_id: docId2 }).ok, false);
    // Replay verifies read-back and commits receipt.
    assert.equal(
      send({ op: "google-verified", sha256: d1.sha256, document_id: docId1, revision: 1, content: t1 }).verified,
      true,
    );
    // Re-plan after crash returns verified: true (skip upload).
    assert.equal(send({ op: "google-plan", sha256: d1.sha256, document_id: docId1 }).verified, true);

    // Pack 2 verified + both sources attached in NotebookLM.
    assert.equal(send({ op: "google-plan", sha256: d2.sha256, document_id: docId2 }).ok, true);
    assert.equal(
      send({ op: "google-verified", sha256: d2.sha256, document_id: docId2, revision: 1, content: t2 }).verified,
      true,
    );
    assert.equal(
      send({ op: "google-source-verified", sha256: d1.sha256, notebook_id: nbId, source_id: "src-1" }).verified,
      true,
    );
    assert.equal(
      send({ op: "google-source-verified", sha256: d2.sha256, notebook_id: nbId, source_id: "src-2" }).verified,
      true,
    );

    // Crash B: Compaction deleted src-1/src-2 and created src-merged, crashed BEFORE google-source-compacted.
    // Reconciliation detects src-merged contains t1 & t2 and re-binds both receipts cleanly.
    assert.equal(
      send({
        op: "google-source-compacted",
        notebook_id: nbId,
        old_source_ids: ["src-1", "src-2"],
        new_source_id: "src-merged",
      }).updated,
      2,
    );
    const r = send({ op: "google-receipts" });
    assert.equal(r.sources[nbId + ":" + d1.sha256].source_id, "src-merged");
    assert.equal(r.sources[nbId + ":" + d2.sha256].source_id, "src-merged");

    // Crash C: Nested second compaction (src-merged -> src-merged-2) preserves ownership for both packs.
    assert.equal(
      send({
        op: "google-source-compacted",
        notebook_id: nbId,
        old_source_ids: ["src-merged"],
        new_source_id: "src-merged-2",
      }).updated,
      2,
    );
    const r2 = send({ op: "google-receipts" });
    assert.equal(r2.sources[nbId + ":" + d1.sha256].source_id, "src-merged-2");
    assert.equal(r2.sources[nbId + ":" + d2.sha256].source_id, "src-merged-2");

    // Crash D: Rollover receipt persists and links old_nb -> new_nb without deleting old receipts.
    const covSha = sha256("coverage-50");
    const ro = send({
      op: "google-rollover-verified",
      old_notebook_id: nbId,
      new_notebook_id: "nb-qa-rollover-2",
      old_title: "NB QA Cap 50",
      coverage_sha: covSha,
      source_count: 50,
      parts: [{ title: "Summ of NB QA Cap 50", sourceId: "summ-1", sha256: covSha }],
    });
    assert.equal(ro.verified, true);
    const r3 = send({ op: "google-receipts" });
    assert.equal(r3.rollovers[nbId].new_notebook_id, "nb-qa-rollover-2");
    assert.equal(r3.rollovers[nbId].source_count, 50);
    assert.equal(r3.docs[d1.sha256].verified, true);
    assert.equal(r3.docs[d2.sha256].verified, true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("real 48/49 pack limit, rollover part validation, and independent memory pagination", () => {
  const root = mkdtempSync(join(tmpdir(), "nb-pack-cap-"));
  try {
    const { cli, send } = makeHost(root);
    cli("setup");
    const chunk = "a".repeat(600_000);
    for (let i = 0; i < 48; i++) {
      assert.equal(
        send({
          version: 1,
          service: "claude",
          account: "a",
          id: "c" + i,
          title: "T" + i,
          messages: [{ id: "m" + i, role: "user", at: 1000 + i, text: chunk }],
        }).ok,
        true,
      );
    }
    cli("build");
    cli("pack");
    const manifest = JSON.parse(readFileSync(join(root, ".data", "packs", "manifest.json"), "utf8"));
    assert.equal(manifest.documents.length, 48);
    assert.equal(manifest.max_sources, 50);
    assert.equal(manifest.reserved_slots, 2);
    assert.equal(manifest.usable_limit, 48);
    assert.equal(manifest.needs_rollover, true);

    // The 49th pack stays local until a destination has capacity.
    assert.equal(
      send({
        version: 1,
        service: "claude",
        account: "a",
        id: "c48",
        title: "T48",
        messages: [{ id: "m48", role: "user", at: 2000, text: chunk }],
      }).ok,
      true,
    );
    cli("build");
    cli("pack");
    const overflow = JSON.parse(readFileSync(join(root, ".data/packs/manifest.json"), "utf8"));
    assert.equal(overflow.documents.length, 49);
    assert.equal(overflow.needs_rollover, true);

    // Rollover validation rejects empty part object.
    const cov = sha256("cov");
    assert.equal(
      send({
        op: "google-rollover-verified",
        old_notebook_id: "nb-a",
        new_notebook_id: "nb-b",
        old_title: "A",
        coverage_sha: cov,
        source_count: 1,
        parts: [{}],
      }).ok,
      false,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("memory pagination produces independent NB Memory parts above 1M UTF-16", () => {
  const root = mkdtempSync(join(tmpdir(), "nb-mem-page-"));
  try {
    const { cli, send } = makeHost(root);
    cli("setup");
    const bigMem = "m".repeat(1_050_000);
    const res = send({ op: "memory", service: "claude", account: "acc1", memory: bigMem });
    assert.equal(res.ok, true);
    assert.equal(res.parts, 2);
    const memManifest = JSON.parse(readFileSync(join(root, ".data", "memory-manifest.json"), "utf8"));
    assert.equal(memManifest.length, 2);
    assert.equal(memManifest[0].title, "NB Memory");
    assert.equal(memManifest[1].title, "NB Memory 2");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("google-preflight and publish.mjs block incomplete archive and tampered pack before any remote mutation", async () => {
  const root = mkdtempSync(join(tmpdir(), "nb-preflight-"));
  try {
    const t1 = "Preflight pack alpha\n";
    const { send, docs } = setupArchiveWithPacks(root, [t1]);
    const [d1] = docs;
    const pubCode = readFileSync(new URL("../publish.mjs", import.meta.url), "utf8");
    const runPublish = async (ctx, st) => {
      const logs = [];
      const fakeConsole = { log: s => logs.push(s) };
      await new Function("context", "state", "console", "return (async () => {" + pubCode + "})();")(
        ctx,
        st,
        fakeConsole,
      );
      return logs;
    };
    let newPageCalls = 0;
    const forbidBrowser = {
      newPage: async () => {
        newPageCalls++;
        throw new Error("remote browser call must not happen");
      },
    };

    // 1. Ready archive passes preflight without binding google_account.
    const ready = send({ op: "google-preflight" });
    assert.equal(ready.ok, true);
    assert.equal(ready.ready, true);
    assert.equal(ready.checked, 1);

    // 2. Incomplete archive (unbuilt message) blocks publish.mjs BEFORE any context.newPage().
    const r = spawnSync(
      "python3",
      [
        "-c",
        `import sqlite3; c=sqlite3.connect(${JSON.stringify(join(root, ".data", "archive.sqlite"))}); c.execute(\"INSERT OR IGNORE INTO conversation(service,account,native_id,title) VALUES('claude','a','unbuilt','t')\"); c.execute(\"INSERT INTO message(conversation_id,native_id,revision,seq,role,at_ms,text,sha256) SELECT min(id),'unbuilt',1,99,'USER',0,'x','x' FROM conversation\"); c.commit()`,
      ],
      { encoding: "utf8" },
    );
    assert.equal(r.status, 0, r.stderr);
    assert.equal(send({ op: "google-preflight" }).ok, false);
    await assert.rejects(() =>
      runPublish(forbidBrowser, {
        repoDir: process.cwd(),
        archiveRoot: root,
        googleAccount: acct,
        notebookId: "nb-qa-1",
      }),
    );
    assert.equal(newPageCalls, 0);

    // Remove the unbuilt message again.
    const r2 = spawnSync(
      "python3",
      [
        "-c",
        `import sqlite3; c=sqlite3.connect(${JSON.stringify(join(root, ".data", "archive.sqlite"))}); c.execute(\"DELETE FROM message WHERE native_id='unbuilt'\"); c.commit()`,
      ],
      { encoding: "utf8" },
    );
    assert.equal(r2.status, 0, r2.stderr);

    // 3. Tampered pack hash blocks publish.mjs BEFORE any context.newPage().
    const packFile = join(root, ".data", "packs", d1.sha256 + ".txt");
    writeFileSync(packFile, "TAMPERED\n");
    assert.equal(send({ op: "google-preflight" }).ok, false);
    await assert.rejects(() =>
      runPublish(forbidBrowser, {
        repoDir: process.cwd(),
        archiveRoot: root,
        googleAccount: acct,
        notebookId: "nb-qa-1",
      }),
    );
    assert.equal(newPageCalls, 0);
    writeFileSync(packFile, t1);

    // 4. Duplicate document_id binding rejected cleanly by preflight and google-plan.
    const docId1 = "doc_preflight_1234567890";
    assert.equal(send({ op: "google-plan", sha256: d1.sha256, document_id: docId1 }).ok, true);
    assert.equal(send({ op: "google-preflight", sha256: d1.sha256, document_id: "doc_other_1234567890123" }).ok, false);
    assert.equal(send({ op: "google-preflight", account: "112500568870931607700" }).ok, false);

    // 5. Rollover replay with followRollover follows chain without re-attaching old verified packs.
    assert.equal(
      send({ op: "google-verified", sha256: d1.sha256, document_id: docId1, revision: 1, content: t1 }).verified,
      true,
    );
    assert.equal(
      send({ op: "google-source-verified", sha256: d1.sha256, notebook_id: "nb-old", source_id: "src-old-1" }).verified,
      true,
    );
    const covSha = sha256("cov-replay");
    assert.equal(
      send({
        op: "google-rollover-verified",
        old_notebook_id: "nb-old",
        new_notebook_id: "nb-new",
        old_title: "Old NB",
        coverage_sha: covSha,
        source_count: 1,
        parts: [{ title: "Summ of Old NB", sourceId: "summ-1", sha256: covSha }],
      }).verified,
      true,
    );
    // Conflicting rollover target is rejected.
    assert.equal(
      send({
        op: "google-rollover-verified",
        old_notebook_id: "nb-old",
        new_notebook_id: "nb-fork",
        old_title: "Old NB",
        coverage_sha: covSha,
        source_count: 1,
        parts: [{ title: "Summ of Old NB", sourceId: "summ-1", sha256: covSha }],
      }).ok,
      false,
    );

    // Mock NotebookLM browser page for followRollover replay check.
    const mockRpcUrls = [];
    const fakePage = {
      goto: async url => {
        mockRpcUrls.push(url);
      },
      waitForFunction: async () => {},
      evaluate: async (fn, arg) => {
        const origFetch = globalThis.fetch;
        const origWin = globalThis.window;
        const origLoc = globalThis.location;
        globalThis.window = { WIZ_global_data: { S06Grb: acct, SNlM0e: "fake", cfb2h: "b", FdrFJe: "f" } };
        globalThis.location = { origin: "https://notebook.google.com" };
        globalThis.fetch = async (url, init) => {
          const body = String(init?.body || "");
          assert.ok(!body.includes("izAoDd"), "must not re-upload pack already covered by prior rollover");
          const payload = JSON.stringify([["Summ of Old NB", [[["summ-1"], "Summ of Old NB", null, [null, 2]]]]]);
          return {
            ok: true,
            text: async () => ")]}'\n" + JSON.stringify([["wrb.fr", "rLM1Ne", payload]]),
          };
        };
        try {
          return await fn(arg);
        } finally {
          globalThis.fetch = origFetch;
          globalThis.window = origWin;
          globalThis.location = origLoc;
        }
      },
      close: async () => {},
    };
    const replayLogs = await runPublish(
      { newPage: async () => fakePage },
      {
        repoDir: process.cwd(),
        archiveRoot: root,
        googleAccount: acct,
        notebookId: "nb-old",
        followRollover: true,
        skipMemory: true,
      },
    );
    const replayOut = JSON.parse(replayLogs.at(-1));
    assert.equal(replayOut.ok, true);
    assert.equal(replayOut.notebookId, "nb-new");
    assert.equal(replayOut.attached.length, 0);
    assert.equal(replayOut.skippedSources.length, 1);
    assert.equal(replayOut.skippedSources[0].coveredByRollover, true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
