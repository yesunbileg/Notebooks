import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import vm from "node:vm";
import crypto from "node:crypto";
import { spawnSync } from "node:child_process";

const bin = path.resolve("target/release/notebooks");
const aiStudioCode = fs.readFileSync(path.resolve("extension/ai_studio.js"), "utf8");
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

function makeAiStudioEnv(account, email, handlers, opts = {}) {
  const fakeKey = "AIza" + "A".repeat(35);
  const authuser = opts.authuser || "0";
  const makeScript = acct =>
    JSON.stringify({
      S06Grb: acct,
      W3Yyqf: acct,
      oPEP7c: email,
      QrtxK: authuser,
      WIu0Nc: fakeKey,
    });
  const ctx = {
    location: { origin: "https://aistudio.google.com", pathname: "/prompts/new_chat" },
    document: {
      scripts: [{ textContent: makeScript(account) }],
      cookie: "SAPISID=test_sapisid_value; __Secure-1PAPISID=test_1p_value",
    },
    TextEncoder,
    Uint8Array,
    crypto: crypto.webcrypto,
    fetch: async (url, init) => {
      assert.ok(url.startsWith("https://alkalimakersuite-pa.clients6.google.com/$rpc/"));
      assert.equal(init.headers["x-goog-api-key"], fakeKey);
      assert.equal(init.headers["x-goog-authuser"], authuser);
      assert.match(init.headers.authorization, /SAPISIDHASH \d+_[0-9a-f]{40}/);
      const op = url.split("/").pop();
      const body = JSON.parse(init.body);
      if (opts.onFetch) opts.onFetch(op, body, ctx, makeScript);
      return { ok: true, json: async () => handlers[op](body) };
    },
  };
  vm.createContext(ctx);
  vm.runInContext(aiStudioCode, ctx);
  return ctx.ai_studio;
}

test("ai_studio adapter lists with pagination, reads chunks/fileMeta, fails closed on memory/file, and ingests cleanly into Rust", async () => {
  let deleted = false;
  const acct = "333333333333333333333";
  const aiStudio = makeAiStudioEnv(acct, "studio@example.com", {
    ListPrompts: body =>
      body.length === 1
        ? [[["prompts/abc123", null, null, null, ["Test Prompt", null, null, null, [["1797838405", 87000000]]]]], "p2"]
        : [[["prompts/def456", null, null, null, ["Second Prompt", null, null, null, [["1797838000", 0]]]]], null],
    ResolveDriveResource: body => {
      const id = body[0];
      if (id === "def456") {
        return [
          [
            "prompts/def456",
            null,
            null,
            [1, null, "models/gemini-helium"],
            ["Second Prompt", null, null, null, [["1797838000", 0]]],
            null,
            null,
            null,
            null,
            null,
            null,
            null,
            [],
            [[]],
          ],
        ];
      }
      const chImg = Array(33).fill(null);
      chImg[1] = ["driveImgId1"];
      chImg[8] = "user";
      chImg[32] = ["1797834894", 777000000];
      const chUser = Array(33).fill(null);
      chUser[0] = "Explain this";
      chUser[8] = "user";
      chUser[32] = ["1797834895", 0];
      const chModel = Array(33).fill(null);
      chModel[0] = "Here is the explanation";
      chModel[8] = "model";
      chModel[16] = 1;
      chModel[32] = ["1797834904", 122000000];
      return [
        [
          "prompts/abc123",
          null,
          null,
          [1, null, "models/gemini-4-hydrogen"],
          ["Test Prompt", null, null, null, [["1797838405", 87000000]]],
          null,
          null,
          null,
          null,
          null,
          null,
          null,
          [],
          [deleted ? [chUser, chModel] : [chImg, chUser, chModel]],
        ],
      ];
    },
  });

  assert.equal(await aiStudio("identify"), acct);
  assert.deepStrictEqual({ ...(await aiStudio("account-info")) }, { id: acct, label: "studio@example.com" });
  await assert.rejects(() => aiStudio("list", "444444444444444444444"), /Unsupported AI Studio response/);
  await assert.rejects(() => aiStudio("memory", acct), /persistent memory endpoint is not verified/);
  await assert.rejects(() => aiStudio("file", acct, {}), /not authorized/);
  await assert.rejects(() => aiStudio("file-chunk", acct, {}), /not authorized/);

  const read = await aiStudio("read", acct, { id: "prompts/abc123", title: "Test Prompt" });
  assert.equal(read.files, 0);
  assert.equal(read.messages[0].hasFile, true);
  assert.equal(read.messages[0].fileMeta[0].id, "driveImgId1");
  assert.equal(read.messages[0].fileMeta[0].status, "blocked_drive_auth");

  const home = fs.mkdtempSync(path.join(os.tmpdir(), "nb-aistudio-"));
  const sr = spawnSync(bin, ["setup"], { env: { ...process.env, NOTEBOOKS_HOME: home } });
  assert.equal(sr.status, 0, sr.stderr.toString());
  const send = makeNativeSender(home);
  const syncCtx = { Math };
  vm.createContext(syncCtx);
  vm.runInContext(syncCode, syncCtx);

  try {
    const legacy = { ...read, id: "legacy", messages: read.messages.map((m, i) => ({
      id: "ch_" + i, text: m.text, role: m.role, at: m.at,
    })) };
    assert.equal(send(legacy).new, 3);
    for (let i = 0; i < 2; i++) {
      const migrated = send({ ...read, id: "legacy" });
      assert.equal(migrated.new, 0);
      assert.equal(migrated.changed, i === 0 ? 1 : 0);
    }
    const first = await syncCtx.syncBatch({
      service: "ai_studio",
      account: acct,
      invoke: (op, a, item) => aiStudio(op, a, item),
      send,
      restart: true,
      limit: 10,
    });
    assert.equal(first.prepared, true);
    assert.equal(first.done, 2);
    assert.equal(first.new, 3);
    assert.equal(first.empty, 1);
    assert.equal(first.filesPending, 1);
    assert.equal(first.filesVerified, 0);
    const packDir = path.join(home, ".data/packs");
    const manifest = JSON.parse(fs.readFileSync(path.join(packDir, "manifest.json"), "utf8"));
    const prepared = manifest.documents.map(doc => fs.readFileSync(path.join(packDir, doc.sha256 + ".txt"), "utf8")).join("");
    assert.doesNotMatch(prepared, /Attachment metadata: |blocked_cors_reencoded|blocked_drive_auth/);
    assert.match(prepared, /driveImgId1/);

    const replay = await syncCtx.syncBatch({
      service: "ai_studio",
      account: acct,
      invoke: (op, a, item) => (assert.notEqual(op, "read", "unchanged chat read again"), aiStudio(op, a, item)),
      send,
      restart: true,
      limit: 10,
    });
    assert.equal(replay.prepared, true);
    assert.equal(replay.new, 0);
    assert.equal(replay.changed, 0);
    assert.equal(replay.skipped, 0);
    assert.equal(replay.done, replay.total);
    deleted = true;
    const shorter = await aiStudio("read", acct, { id: "prompts/abc123", title: "Test Prompt" });
    assert.deepEqual(shorter.messages.map(m => m.id), read.messages.slice(1).map(m => m.id));
    const outbox = path.join(home, ".data/outbox");
    assert.match(fs.readdirSync(outbox).map(name => fs.readFileSync(path.join(outbox,name),"utf8")).join(""), /blocked_drive_auth/);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("ai_studio fails closed on malformed list/read payloads, cursor loops, and account switches", async () => {
  const acct = "333333333333333333333";

  const badList = makeAiStudioEnv(acct, "s@example.com", { ListPrompts: () => [{ bad: true }, null] });
  await assert.rejects(() => badList("list", acct), /Unsupported AI Studio response/);

  const badCursor = makeAiStudioEnv(acct, "s@example.com", { ListPrompts: () => [[], 42] });
  await assert.rejects(() => badCursor("list", acct), /Unsupported AI Studio response/);

  const loopList = makeAiStudioEnv(acct, "s@example.com", { ListPrompts: () => [[], "same-cursor"] });
  await assert.rejects(() => loopList("list", acct), /Unsupported AI Studio response/);

  const badChunks = makeAiStudioEnv(acct, "s@example.com", {
    ResolveDriveResource: () => [
      ["prompts/abc", null, null, null, ["T"], null, null, null, null, null, null, null, [], "not-array"],
    ],
  });
  await assert.rejects(
    () => badChunks("read", acct, { id: "prompts/abc", title: "T" }),
    /Unsupported AI Studio response/,
  );

  const badChunkItem = makeAiStudioEnv(acct, "s@example.com", {
    ResolveDriveResource: () => [
      ["prompts/abc", null, null, null, ["T"], null, null, null, null, null, null, null, [], [["not-array"]]],
    ],
  });
  await assert.rejects(
    () => badChunkItem("read", acct, { id: "prompts/abc", title: "T" }),
    /Unsupported AI Studio response/,
  );

  const switchAs = makeAiStudioEnv(
    acct,
    "s@example.com",
    {
      ListPrompts: () => [[], null],
    },
    {
      authuser: "2",
      onFetch: (_op, _body, ctx, makeScript) => {
        ctx.document.scripts[0].textContent = makeScript("555555555555555555555");
      },
    },
  );
  await assert.rejects(() => switchAs("list", acct), /Unsupported AI Studio response/);
});

test("ai_studio preserves both drive refs on file-only chunk, rejects wrong prompt id, and catches W3Yyqf drift", async () => {
  const acct = "333333333333333333333";
  const chBoth = Array(33).fill(null);
  chBoth[1] = ["driveImgBoth"];
  chBoth[3] = ["driveFileBoth"];
  chBoth[8] = "user";
  chBoth[32] = ["1797834900", 0];
  const aiStudio = makeAiStudioEnv(acct, "s@example.com", {
    ResolveDriveResource: () => [
      ["prompts/both1", null, null, null, ["Both"], null, null, null, null, null, null, null, [], [[chBoth]]],
    ],
  });

  const res = await aiStudio("read", acct, { id: "prompts/both1", title: "Both" });
  assert.equal(res.messages.length, 1);
  assert.equal(res.messages[0].text, "[Drive image: driveImgBoth] [Drive file: driveFileBoth]");
  assert.equal(res.messages[0].hasFile, true);
  assert.equal(res.messages[0].fileMeta.length, 2);
  assert.deepStrictEqual(
    [...res.messages[0].fileMeta.map(f => f.status)],
    ["blocked_drive_auth", "blocked_drive_auth"],
  );

  const wrongId = makeAiStudioEnv(acct, "s@example.com", {
    ResolveDriveResource: () => [
      ["prompts/other", null, null, null, ["Other"], null, null, null, null, null, null, null, [], [[]]],
    ],
  });
  await assert.rejects(
    () => wrongId("read", acct, { id: "prompts/expected", title: "Expected" }),
    /Unsupported AI Studio response/,
  );

  const w3Drift = makeAiStudioEnv(
    acct,
    "s@example.com",
    {
      ListPrompts: () => [[], null],
    },
    {
      onFetch: (_op, _body, ctx) => {
        const cfg = JSON.parse(ctx.document.scripts[0].textContent);
        cfg.W3Yyqf = "666666666666666666666";
        ctx.document.scripts[0].textContent = JSON.stringify(cfg);
      },
    },
  );
  await assert.rejects(() => w3Drift("list", acct), /Unsupported AI Studio response/);
});

test("AI Studio leaves missing times unknown on the wire and in Rust", async () => {
  const acct = "333333333333333333333";
  const chunk = ["content"];
  chunk[8] = "user";
  const root = ["prompts/no-time"];
  root[13] = [[chunk]];
  const provider = makeAiStudioEnv(acct, "s@example.com", { ResolveDriveResource: () => [root] });
  const chat = await provider("read", acct, {id: root[0]});
  assert.equal(chat.messages[0].at, null);
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "nb-unknown-"));
  try {
    assert.equal(spawnSync(bin, ["setup"], {env: {...process.env, NOTEBOOKS_HOME:home}}).status,0);
    const send = makeNativeSender(home);
    assert.equal(send(chat).new,1);
    assert.equal(send(chat).skipped,1);
    assert.equal(spawnSync(bin, ["build"], {env: {...process.env, NOTEBOOKS_HOME:home}}).status,0);
    const out = path.join(home, ".data/outbox");
    const text = fs.readFileSync(path.join(out,fs.readdirSync(out)[0]),"utf8");
    assert.doesNotMatch(text,/1970-/);
    assert.match(text,/content/);
  } finally { fs.rmSync(home,{recursive:true,force:true}); }
});
