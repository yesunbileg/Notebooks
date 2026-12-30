import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import vm from "node:vm";
import { spawnSync } from "node:child_process";

const bin = path.resolve("target/release/notebooks");
const geminiCode = fs.readFileSync(path.resolve("extension/gemini.js"), "utf8");
const syncCode = fs.readFileSync(path.resolve("extension/sync.js"), "utf8");

function makeNativeSender(home) {
  return data => {
    const body = Buffer.from(JSON.stringify(data));
    const head = Buffer.alloc(4);
    head.writeUInt32LE(body.length, 0);
    const r = spawnSync(bin, ["native"], {
      input: Buffer.concat([head, body]),
      env: { ...process.env, NOTEBOOKS_HOME: home },
      maxBuffer: 32 * 1024 * 1024,
    });
    assert.equal(r.status, 0, r.stderr.toString());
    const n = r.stdout.readUInt32LE(0);
    return JSON.parse(r.stdout.subarray(4, 4 + n).toString());
  };
}

function makeGeminiEnv(account, email, handlers, opts = {}) {
  const seenUrls = [];
  const ctx = {
    location: { origin: "https://gemini.google.com", pathname: opts.pathname || "/app" },
    window: {
      WIZ_global_data: {
        S06Grb: account,
        W3Yyqf: account,
        oPEP7c: email,
        SNlM0e: "at-token",
        cfb2h: "boq_test",
        FdrFJe: "12345",
      },
    },
    URL,
    URLSearchParams,
    fetch: async (url, init) => {
      seenUrls.push(String(url));
      const rpc = new URL(url).searchParams.get("rpcids");
      const freq = JSON.parse(init.body.get("f.req"));
      const args = JSON.parse(freq[0][0][1]);
      if (opts.onFetch) opts.onFetch(rpc, args, ctx);
      const payload = handlers[rpc](args);
      const line = JSON.stringify([["wrb.fr", rpc, JSON.stringify(payload)]]);
      return { ok: true, text: async () => ")]}'\n" + line + "\n" };
    },
  };
  vm.createContext(ctx);
  vm.runInContext(geminiCode, ctx);
  ctx.gemini._seenUrls = seenUrls;
  return ctx.gemini;
}

test("gemini adapter extracts timestamps, models, branch parents, fileMeta, saved_info and replays cleanly", async () => {
  const acct = "111111111111111111111";
  const imgTurn = Array(16).fill(null);
  imgTurn[0] = ["c_1", "r_2"];
  imgTurn[1] = ["c_1", "r_1", "rc_1"];
  imgTurn[2] = ["Follow up"];
  const cand = Array(13).fill(null);
  cand[0] = "rc_2";
  cand[1] = ["Second answer"];
  const c12 = Array(8).fill(null);
  const imgMeta = Array(16).fill(null);
  imgMeta[2] = "watermarked_img_test.jpg";
  imgMeta[9] = [1798443118, 123000000];
  imgMeta[11] = "image/jpeg";
  imgMeta[15] = [1344, 756, 396729];
  c12[7] = [[[[null, null, null, imgMeta]]]];
  cand[12] = c12;
  const t3 = Array(22).fill(null);
  t3[0] = [cand];
  t3[21] = "4 Hydrogen";
  imgTurn[3] = t3;
  imgTurn[4] = [1798443118, 999000000];

  const gemini = makeGeminiEnv(acct, "user@example.com", {
    ZKcapf: args =>
      args.length === 1
        ? [
            [
              ["id2", "Second fact"],
              ["id1", "First fact"],
            ],
            "next-mem",
          ]
        : [[["id3", "Third fact"]], null],
    MaZiqc: args =>
      args.length === 1
        ? [null, "p2", [["c_1", "First Chat", null, null, null, [1798443118, 500000000]]]]
        : [null, null, [["c_2", "Empty Chat", null, null, null, [1798443000, 0]]]],
    hNvQHb: args => {
      if (args[0] === "c_2") return [[], null];
      if (args[2] === null) return [[imgTurn], "turn-p2"];
      return [
        [
          [
            ["c_1", "r_1"],
            null,
            ["Hello"],
            [
              [["rc_1", ["First answer"]]],
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              null,
              "3.5 Flash-Lite",
            ],
            [1798443100, 250000000],
          ],
        ],
        null,
      ];
    },
  });

  assert.equal(await gemini("identify"), acct);
  assert.deepStrictEqual({ ...(await gemini("account-info")) }, { id: acct, label: "user@example.com" });
  await assert.rejects(() => gemini("list", "222222222222222222222"), /Unsupported Gemini response/);
  await assert.rejects(() => gemini("file", acct, {}), /CORS\/re-encoded/);
  await assert.rejects(() => gemini("file-chunk", acct, {}), /CORS\/re-encoded/);

  const read = await gemini("read", acct, { id: "c_1", title: "First Chat" });
  assert.equal(read.files, 0);
  const lastMsg = read.messages[read.messages.length - 1];
  assert.equal(lastMsg.model, "4 Hydrogen");
  assert.equal(lastMsg.fileMeta.length, 1);
  assert.equal(lastMsg.fileMeta[0].name, "watermarked_img_test.jpg");
  assert.equal(lastMsg.fileMeta[0].size, 396729);
  assert.equal(lastMsg.fileMeta[0].status, "blocked_cors_reencoded");
  assert.equal(lastMsg.hasFile, true);

  const home = fs.mkdtempSync(path.join(os.tmpdir(), "nb-gemini-"));
  const sr = spawnSync(bin, ["setup"], { env: { ...process.env, NOTEBOOKS_HOME: home } });
  assert.equal(sr.status, 0, sr.stderr.toString());
  const send = makeNativeSender(home);
  const syncCtx = { Math };
  vm.createContext(syncCtx);
  vm.runInContext(syncCode, syncCtx);

  try {
    const first = await syncCtx.syncBatch({
      service: "gemini",
      account: acct,
      invoke: (op, a, item) => gemini(op, a, item),
      send,
      restart: true,
      limit: 10,
    });
    assert.equal(first.prepared, true);
    assert.equal(first.done, 2);
    assert.equal(first.new, 4);
    assert.equal(first.empty, 1);
    assert.equal(first.filesPending, 1);
    assert.equal(first.filesVerified, 0);
    const packDir = path.join(home, ".data/packs");
    const manifest = JSON.parse(fs.readFileSync(path.join(packDir, "manifest.json"), "utf8"));
    const prepared = manifest.documents.map(doc => fs.readFileSync(path.join(packDir, doc.sha256 + ".txt"), "utf8")).join("");
    assert.doesNotMatch(prepared, /Attachment metadata: |blocked_cors_reencoded|blocked_drive_auth/);
    assert.match(prepared, /watermarked_img_test/);

    const mem = fs.readFileSync(path.join(home, ".data/memory-1.txt"), "utf8");
    assert.match(mem, /\[id1\]\nFirst fact/);
    assert.match(mem, /\[id3\]\nThird fact/);

    const replay = await syncCtx.syncBatch({
      service: "gemini",
      account: acct,
      invoke: (op, a, item) => (assert.notEqual(op, "read", "unchanged chat read again"), gemini(op, a, item)),
      send,
      restart: true,
      limit: 10,
    });
    assert.equal(replay.prepared, true);
    assert.equal(replay.new, 0);
    assert.equal(replay.changed, 0);
    assert.equal(replay.skipped, 0);
    assert.equal(replay.done, replay.total);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("gemini captures multiple candidate branches, file-only turns, and /u/N/ container path", async () => {
  const acct = "111111111111111111111";
  const c12 = Array(8).fill(null);
  const imgMeta = Array(16).fill(null);
  imgMeta[2] = "only_image.png";
  imgMeta[9] = [1798443200, 0];
  imgMeta[11] = "image/png";
  imgMeta[15] = [512, 512, 42000];
  c12[7] = [[[[null, null, null, imgMeta]]]];
  const cand1 = Array(13).fill(null);
  cand1[0] = "rc_img";
  cand1[1] = [""];
  cand1[12] = c12;
  const cand2 = ["rc_alt", ["Alternative branch"]];
  const cand3 = ["rc_empty", null];
  const t3 = Array(22).fill(null);
  t3[0] = [cand1, cand2, cand3];
  t3[21] = "4 Hydrogen";
  const gemini = makeGeminiEnv(
    acct,
    "u@example.com",
    {
      hNvQHb: () => [[[["c_b", "r_1"], null, ["Prompt"], t3, [1798443200, 0]]], null],
    },
    { pathname: "/u/2/app" },
  );

  const res = await gemini("read", acct, { id: "c_b", title: "Branches" });
  assert.ok(gemini._seenUrls[0].startsWith("https://gemini.google.com/u/2/_/BardChatUi/data/batchexecute"));
  assert.equal(res.emptyAnswers, 1);
  assert.equal(res.messages.length, 3);
  assert.equal(res.messages[0].id, "r_1/u");
  assert.equal(res.messages[1].id, "r_1/a");
  assert.equal(res.messages[1].text, "[Gemini attachment]");
  assert.equal(res.messages[1].hasFile, true);
  assert.equal(res.messages[1].parent, "r_1/u");
  assert.equal(res.messages[2].id, "r_1/a/rc_alt");
  assert.equal(res.messages[2].text, "Alternative branch");
  assert.equal(res.messages[2].parent, "r_1/u");
});

test("gemini distinguishes genuinely empty saved_info from malformed responses and account switches", async () => {
  const acct = "111111111111111111111";
  const emptyGem = makeGeminiEnv(acct, "u@example.com", { ZKcapf: () => [] });
  const emptyRes = await emptyGem("memory", acct);
  assert.equal(emptyRes.entries.saved_info, "");

  const badGem = makeGeminiEnv(acct, "u@example.com", { ZKcapf: () => ({ unexpected: true }) });
  await assert.rejects(() => badGem("memory", acct), /Unsupported Gemini response/);

  const badMemCursor = makeGeminiEnv(acct, "u@example.com", { ZKcapf: () => [[["id1", "v"]], 123] });
  await assert.rejects(() => badMemCursor("memory", acct), /Unsupported Gemini response/);

  const badListCursor = makeGeminiEnv(acct, "u@example.com", { MaZiqc: () => [null, 999, []] });
  await assert.rejects(() => badListCursor("list", acct), /Unsupported Gemini response/);

  const badReadCursor = makeGeminiEnv(acct, "u@example.com", { hNvQHb: () => [[], { bad: true }] });
  await assert.rejects(() => badReadCursor("read", acct, { id: "c_1", title: "T" }), /Unsupported Gemini response/);

  const switchGem = makeGeminiEnv(
    acct,
    "u@example.com",
    {
      MaZiqc: () => [null, null, []],
    },
    {
      onFetch: (_rpc, _args, ctx) => {
        ctx.window.WIZ_global_data.S06Grb = "999999999999999999999";
      },
    },
  );
  await assert.rejects(() => switchGem("list", acct), /Unsupported Gemini response/);
});

test("gemini preserves file-only candidate with null text slot, resolves branch id collisions, and catches W3Yyqf drift", async () => {
  const acct = "111111111111111111111";
  const c12 = Array(8).fill(null);
  const imgMeta = Array(16).fill(null);
  imgMeta[2] = "null_text_img.png";
  imgMeta[9] = [1798443300, 0];
  imgMeta[11] = "image/png";
  imgMeta[15] = [640, 480, 12345];
  c12[7] = [[[[null, null, null, imgMeta]]]];
  const candNullWithFile = Array(13).fill(null);
  candNullWithFile[0] = "rc_null_file";
  candNullWithFile[1] = null;
  candNullWithFile[12] = c12;
  const candDupA = ["2", ["Branch A"]];
  const candDupB = ["2", ["Branch B"]];
  const candDupC = [null, ["Branch C"]];
  const t3 = Array(22).fill(null);
  t3[0] = [candNullWithFile, candDupA, candDupB, candDupC];
  const gemini = makeGeminiEnv(acct, "u@example.com", {
    hNvQHb: () => [[[["c_f", "r_1"], null, ["Prompt"], t3, [1798443300, 0]]], null],
  });

  const res = await gemini("read", acct, { id: "c_f", title: "Edge Branches" });
  assert.equal(res.emptyAnswers, 0);
  const asst = res.messages.filter(m => m.role === "assistant");
  assert.equal(asst.length, 4);
  assert.equal(asst[0].text, "[Gemini attachment]");
  assert.equal(asst[0].hasFile, true);
  assert.equal(asst[0].fileMeta[0].name, "null_text_img.png");
  assert.equal(new Set(asst.map(m => m.id)).size, 4);

  const w3Drift = makeGeminiEnv(
    acct,
    "u@example.com",
    {
      MaZiqc: () => [null, null, []],
    },
    {
      onFetch: (_rpc, _args, ctx) => {
        ctx.window.WIZ_global_data.W3Yyqf = "888888888888888888888";
      },
    },
  );
  await assert.rejects(() => w3Drift("list", acct), /Unsupported Gemini response/);
});

test("saved_info pagination deduplicates exact overlaps and rejects a conflicting snapshot", async () => {
  const account = "111111111111111111111";
  for (const text of ["original", "changed"]) {
    const provider = makeGeminiEnv(account, "u@example.com", {
      ZKcapf: args => args.length === 1
        ? [[["id", "original"]], "next"]
        : [[["id", text]], null],
    });
    if (text === "original") assert.equal((await provider("memory", account)).entries.saved_info, "[id]\noriginal");
    else await assert.rejects(provider("memory", account), /Unsupported Gemini response/);
  }
});
