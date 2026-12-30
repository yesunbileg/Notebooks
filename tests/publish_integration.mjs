import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";
import test from "node:test";

const bin = new URL("../target/release/notebooks", import.meta.url).pathname;
const acct = "100000000000000000001";
const sha256 = (s) => createHash("sha256").update(s).digest("hex");

function makeHost(root) {
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  const cli = (...args) => {
    const r = spawnSync(bin, args, { env, encoding: "utf8" });
    assert.equal(r.status, 0, r.stderr || r.stdout);
    return r.stdout;
  };
  const send = (obj) => {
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
  const docs = texts.map((t) => {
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
    for (const [i, part] of memManifest.entries()) {
      const body = readFileSync(join(root, ".data", `memory-${i + 1}.txt`), "utf8");
      assert.ok((body + "\nSHA256: " + part.sha256 + "\n").length <= 1_000_000);
    }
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
    const { publish } = await import("../publish.mjs");
    let remoteCalls = 0;
    const forbidRemote = {
      account: acct,
      notebook() {
        remoteCalls++;
        throw Error("unexpected remote operation");
      },
      request() {
        remoteCalls++;
        throw Error("unexpected remote operation");
      },
    };
    const runPublish = (direct, st) => publish({ ...st, direct });
    // 1. Ready archive passes preflight without binding google_account.
    const ready = send({ op: "google-preflight" });
    assert.equal(ready.ok, true);
    assert.equal(ready.ready, true);
    assert.equal(ready.checked, 1);

    // 2. Incomplete archive (unbuilt message) blocks publish.mjs BEFORE any HTTP request.
    const r = spawnSync(
      "python3",
      [
        "-c",
        `import sqlite3; c=sqlite3.connect(${
          JSON.stringify(join(root, ".data", "archive.sqlite"))
        }); c.execute(\"INSERT OR IGNORE INTO conversation(service,account,native_id,title) VALUES('claude','a','unbuilt','t')\"); c.execute(\"INSERT INTO message(conversation_id,native_id,revision,seq,role,at_ms,text,sha256) SELECT min(id),'unbuilt',1,99,'USER',0,'x','x' FROM conversation\"); c.commit()`,
      ],
      { encoding: "utf8" },
    );
    assert.equal(r.status, 0, r.stderr);
    assert.equal(send({ op: "google-preflight" }).ok, false);
    await assert.rejects(() =>
      runPublish(forbidRemote, {
        repoDir: process.cwd(),
        archiveRoot: root,
        googleAccount: acct,
        notebookId: "nb-qa-1",
      })
    );
    assert.equal(remoteCalls, 0);

    // Remove the unbuilt message again.
    const r2 = spawnSync(
      "python3",
      [
        "-c",
        `import sqlite3; c=sqlite3.connect(${
          JSON.stringify(join(root, ".data", "archive.sqlite"))
        }); c.execute(\"DELETE FROM message WHERE native_id='unbuilt'\"); c.commit()`,
      ],
      { encoding: "utf8" },
    );
    assert.equal(r2.status, 0, r2.stderr);

    // 3. Tampered pack hash blocks publish.mjs BEFORE any HTTP request.
    const packFile = join(root, ".data", "packs", d1.sha256 + ".txt");
    writeFileSync(packFile, "TAMPERED\n");
    assert.equal(send({ op: "google-preflight" }).ok, false);
    await assert.rejects(() =>
      runPublish(forbidRemote, {
        repoDir: process.cwd(),
        archiveRoot: root,
        googleAccount: acct,
        notebookId: "nb-qa-1",
      })
    );
    assert.equal(remoteCalls, 0);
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

    const replayOut = await runPublish(
      {
        account: acct,
        notebook: async () => ({ S06Grb: acct, SNlM0e: "fake", cfb2h: "b", FdrFJe: "f" }),
        request: async (url) => {
          assert.equal(url.searchParams.get("rpcids"), "rLM1Ne");
          const data = [["Summ of Old NB", [[["summ-1"], "Summ of Old NB", null, [null, 2]]], "nb-new"]];
          return new Response(JSON.stringify([["wrb.fr", "rLM1Ne", JSON.stringify(data)]]));
        },
      },
      {
        repoDir: process.cwd(),
        archiveRoot: root,
        googleAccount: acct,
        notebookId: "nb-old",
        followRollover: true,
        skipMemory: true,
      },
    );

    assert.equal(replayOut.ok, true);
    assert.equal(replayOut.notebookId, "nb-new");
    assert.equal(replayOut.attached.length, 0);
    assert.equal(replayOut.skippedSources.length, 1);
    assert.equal(replayOut.skippedSources[0].coveredByRollover, true);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("direct private HTTP publishes 24 packs with exact readback and zero duplicate writes", async () => {
  const { publish } = await import("../publish.mjs");
  const { directSession } = await import("../direct.mjs");
  const root = mkdtempSync(join(tmpdir(), "nb-direct-"));
  try {
    const texts = Array.from({ length: 24 }, (_, i) => "Чат " + i + " — content");
    setupArchiveWithPacks(root, texts);
    const docs = new Map(), sources = [];
    let writes = 0;
    let directSourceChanged = false;
    const direct = directSession({
      account: acct,
      notebook: async () => ({ S06Grb: acct, SNlM0e: "test", cfb2h: "a", FdrFJe: "b" }),
      document: async (id) => {
        const content = docs.get(id);
        return {
          "docs-pid": acct,
          id,
          saveUrl: "https://docs.google.com/document/d/" + id + "/save?id=" + id + "&token=test&sid=stub",
          chunks: [{
            revision: content ? 2 : 1,
            parts: [{ commands: content ? [{ ty: "is", ibi: 1, s: content }] : [] }],
          }],
        };
      },
      authorizedFetch: async (url, init) => {
        if (url.pathname.endsWith("/create")) {
          const id = "test_document_00000000" + docs.size;
          docs.set(id, "");
          writes++;
          return new Response(null, { status: 302, headers: { location: "/document/d/" + id + "/edit" } });
        }
        if (url.pathname.endsWith("/save")) {
          const id = url.searchParams.get("id");
          docs.set(id, JSON.parse(init.body.get("bundles"))[0].commands[0].s);
          writes++;
          return Response.json({
            metadata: { serverRevision: 1, needsTransformOnClient: false },
            revisionRanges: [[2, 2]],
          });
        }
        const method = url.searchParams.get("rpcids");
        const args = JSON.parse(JSON.parse(init.body.get("f.req"))[0][0][1]);
        let data;
        if (method === "rLM1Ne") data = [["My NB", sources, "nb-test"]];
        else if (method === "izAoDd") {
          const id = args[0][0][0][0], sid = "source-" + sources.length;
          sources.push([[sid], "Test", [[id]]]);
          writes++;
          data = [[[[sid]]]];
        } else if (method === "hizoJc") {
          const source = sources.find((s) => s[0][0] === args[0][0]);
          data = [null, null, null, [directSourceChanged ? "edited" : docs.get(source[2][0][0])]];
        } else throw Error("unknown RPC");
        return Response.json([["wrb.fr", method, JSON.stringify(data)]]);
      },
    });
    const opts = {
      direct,
      googleAccount: acct,
      notebookId: "nb-test",
      archiveRoot: root,
      repoDir: process.cwd(),
      skipMemory: true,
    };
    await assert.rejects(publish({ ...opts, direct: null }), /Authenticated direct/);
    assert.equal(writes, 0);
    const first = await publish(opts);
    assert.equal(first.statusRecorded, true);
    assert.equal(first.attached.length, 24);
    assert.deepEqual([...docs.values()], texts);
    assert.equal(writes, 72);
    const again = await publish(opts);
    assert.equal(again.skippedSources.length, 24);
    const firstId = sources[0][2][0][0];
    docs.set(firstId, "");
    await assert.rejects(publish(opts), /Verified Google Doc changed/);
    docs.set(firstId, texts[0]);
    directSourceChanged = true;
    await assert.rejects(publish(opts), /Verified NotebookLM source changed/);
    assert.equal(writes, 72);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("rollover reads 49 sources, automatically summarizes each, carries memory and keeps the old 50", async () => {
  const { notebook } = await import("../notebooklm.mjs");
  const root = mkdtempSync(join(tmpdir(), "nb-rollover-"));
  try {
    makeHost(root).cli("setup");
    const mem = "Persistent memory";
    writeFileSync(join(root, ".data/memory-1.txt"), mem);
    writeFileSync(
      join(root, ".data/memory-manifest.json"),
      JSON.stringify([{ title: "NB Memory", sha256: sha256(mem) }]),
    );
    const old = Array.from({ length: 50 }, (_, i) => [["old-" + i], i === 49 ? "NB Memory" : "Source " + i]);
    const fresh = [], saved = new Map();
    let creates = 0;
    const direct = {
      account: acct,
      notebook: async () => ({ S06Grb: acct, SNlM0e: "test", cfb2h: "a", FdrFJe: "b" }),
      request: async (url, init) => {
        const method = url.searchParams.get("rpcids");
        const args = JSON.parse(JSON.parse(init.body.get("f.req"))[0][0][1]);
        let data;
        if (method === "rLM1Ne") {
          data = [[args[0] === "old" ? "Old" : "Summ of Old", args[0] === "old" ? old : fresh, args[0]]];
        } else if (method === "CCqFvf") {
          creates++;
          data = [null, null, "new"];
        } else if (method === "izAoDd") {
          assert.equal(args[1], "new");
          const [title, text] = args[0][0][1], sid = "new-" + fresh.length;
          fresh.push([[sid], title]);
          saved.set(sid, text);
          if (sid === "new-0") throw Error("lost response");
          data = [[[[sid]]]];
        } else if (method === "hizoJc") {
          const id = args[0][0];
          data = [null, null, null, [saved.get(id) ?? id + " " + "word ".repeat(1500)]];
        } else throw Error("unexpected mutation");
        return Response.json([["wrb.fr", method, JSON.stringify(data)]]);
      },
    };
    const options = {
      direct,
      repoDir: process.cwd(),
      archiveRoot: root,
      googleAccount: acct,
      notebookId: "old",
      nblmOp: "summ-rollover",
    };
    const digest = sha256("old-0 " + "word ".repeat(1500));
    const preview = await notebook({
      ...options, dryRun: true, rolloverSummaries: { [digest]: "😀".repeat(500_001) },
    });
    assert.equal(preview.parts.length, 2);
    assert.ok(preview.parts.every(part => part.chars <= 1_000_000));
    assert.equal(creates, 0);
    await assert.rejects(notebook(options), /lost response/);
    assert.equal(fresh.length, 1);
    const extra = Array.from({ length: 46 }, (_, i) => [["other-" + i], "Other " + i]);
    fresh.push(...extra);
    await assert.rejects(notebook(options), /no room for the next pack/);
    assert.equal(fresh.length, 47);
    fresh.splice(1);
    const out = await notebook(options);
    assert.deepEqual((await notebook(options)).parts, out.parts);
    assert.equal(saved.get("new-0").split("Automatic excerpts:").length, 50);
    saved.set("new-0", "modified");
    await assert.rejects(notebook(options), /part content mismatch/);
    const original = old[0][1];
    old[0][1] = "altered title";
    await assert.rejects(notebook(options), /checkpoint conflict/);
    old[0][1] = original;
    assert.equal(out.coverageComplete, true);
    assert.equal(out.sourceCount, 49);
    assert.equal(creates, 1);
    assert.deepEqual(fresh.map((s) => s[1]), ["Summ of Old", "NB Memory"]);
    assert.ok(saved.get("new-1").includes(mem));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("repeated attachment messages can be packed without modifying the archived text", () => {
  const root = mkdtempSync(join(tmpdir(), "nb-repeat-"));
  try {
    const { cli, send } = makeHost(root);
    cli("setup");
    const messages = ["a", "b"].map(id => ({
      id, role: "user", at: 1000, text: "Same question", hasFile: true,
      fileMeta: [{ source: "ai_studio_drive_ref", status: "blocked_drive_auth", id: "same-file" }],
    }));
    assert.equal(send({ service: "ai_studio", id: "repeat", title: "Repeat", messages }).new, 2);
    cli("build");
    cli("pack");
    const dir = join(root, ".data/packs");
    const [doc] = JSON.parse(readFileSync(join(dir, "manifest.json"))).documents;
    const text = readFileSync(join(dir, doc.sha256 + ".txt"), "utf8");
    assert.equal(text.split("Drive ID: same-file").length, 3);
    assert.doesNotMatch(text, /blocked_drive_auth/);
    const raw = readFileSync(join(root, ".data/outbox", doc.parts[0] + ".md"), "utf8");
    assert.equal(raw.split("blocked_drive_auth").length, 3);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("memory sync validates every existing body and inventory before deleting any source", async () => {
  const { notebook } = await import("../notebooklm.mjs");
  const root = mkdtempSync(join(tmpdir(), "nb-memory-guard-"));
  try {
    makeHost(root).cli("setup");
    const file = join(root, ".data/memory-manifest.json");
    writeFileSync(file, "[]");
    let sources = [[["existing"], "NB Memory"]];
    let body = "edited\nSHA256: " + sha256("original") + "\n";
    const writes = [];
    const direct = {
      account: acct,
      notebook: async () => ({ S06Grb: acct, SNlM0e: "test" }),
      request: async url => {
        const method = url.searchParams.get("rpcids");
        let data;
        if (method === "rLM1Ne") data = [["Old", sources, "old"]];
        else if (method === "hizoJc") data = [null,null,null,[body]];
        else writes.push(method);
        return Response.json([["wrb.fr", method, JSON.stringify(data ?? [])]]);
      },
    };
    const sync = () => notebook({ direct, archiveRoot: root, googleAccount: acct, notebookId: "old", nblmOp: "sync-memory" });
    await assert.rejects(sync(), /memory source/i);
    body = "original\nSHA256: " + sha256("original") + "\n";
    sources.push(sources[0]);
    await assert.rejects(sync(), /schema/);
    sources.pop();
    writeFileSync(file, JSON.stringify([{ title: "Other", sha256: sha256("foo") }]));
    writeFileSync(join(root, ".data/memory-1.txt"), "foo");
    await assert.rejects(sync(), /memory manifest/i);
    assert.deepEqual(writes, []);
    writeFileSync(file, "[]");
    assert.deepEqual((await sync()).removed, ["existing"]);
    assert.deepEqual(writes, ["tGMBJ"]);
  } finally {
    rmSync(root, {recursive: true, force: true});
  }
});
