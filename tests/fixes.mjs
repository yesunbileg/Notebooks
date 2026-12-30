// Regression tests for the extension defects. No browser and no network.
import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

const src = name => fs.readFileSync(new URL("../extension/" + name, import.meta.url), "utf8");
const context = { URL, Date, Math, setTimeout, clearTimeout };
runInNewContext(src("accounts.js") + "\nthis.api = { createServiceLimiter, syncAccounts, boundInvoke, createCooldowns };", context);
const { createServiceLimiter, syncAccounts, boundInvoke, createCooldowns } = context.api;
const syncBatch = new Function(src("sync.js") + "\nreturn syncBatch;")();

// A minimal host: keeps the pending list and rejects whatever `reject` names.
function host(ids, reject) {
  const done = new Set();
  const calls = [];
  const state = () => ({ ok: true, run: 1, total: ids.length, done: done.size, pending: ids.filter(id => !done.has(id)), prepared: false });
  return {
    done,
    calls,
    send: async data => {
      calls.push(data);
      const reason = reject(data);
      if (reason) return { ok: false, error: reason };
      if (data.op === "sync-state") return { ...state(), pending: state().pending.filter(id => !data.deferred?.includes(id)) };
      if (data.op === "sync-ack") done.add(data.id);
      return { ok: true, new: 1, changed: 0, skipped: 0 };
    },
  };
}
const read = service => async (op, account, id) => ({
  id, account, service, files: 0, sourceCount: 1,
  messages: [{ id: "m", role: "user", at: 1, text: "x" }],
});

test("one rejected chat does not stop the account", async () => {
  const native = host(["a", "bad-429a", "c"], d => d.id === "bad-429a" && d.messages ? "bad file metadata" : "");
  const failures = new Map();
  const run = () => syncBatch({ service: "claude", account: "u", invoke: read("claude"), send: native.send, failures, limit: 3 });
  await assert.rejects(run, /1 unreadable chats pending.*bad file metadata/);
  assert.deepEqual([...native.done].sort(), ["a", "c"]);
  assert.ok(native.calls.some(c => c.op === "prepare"), "imported chats are still built");
});

test("a broken host still stops the batch at once", async () => {
  for (const reason of ["archive is damaged: x", "another notebooks process is running (lock timeout)", "No space left on device (os error 28)"]) {
    const native = host(["a", "b"], d => (d.messages ? reason : ""));
    await assert.rejects(
      syncBatch({ service: "claude", account: "u", invoke: read("claude"), send: native.send, failures: new Map() }),
      /Native host rejected/,
    );
    assert.equal(native.done.size, 0);
  }
});

test("the verified email and empty-answer marker reach the host", async () => {
  const native = host(["a"], () => "");
  const invoke = async (op, account, item) => ({ ...(await read("claude")(op, account, item)), emptyAnswers: 1 });
  await syncBatch({ service: "claude", account: "u", invoke, send: native.send, label: "me@gmail.com" });
  assert.equal(native.calls.find(c => c.messages).email, "me@gmail.com");
  assert.equal(native.calls.find(c => c.op === "sync-ack").volatile, true);
});

test("adapters hand their real error across executeScript", async () => {
  const adapters = ["claude", "claude_duet", "gemini", "ai_studio", "chatgpt", "chatgpt_dots", "chatgpt_codex"];
  for (const name of adapters) {
    // Chrome serializes the function source; it must work with nothing but page globals.
    const fn = new Function(src(name + ".js") + "\nreturn " + name + ";")();
    const injected = runInNewContext("(" + fn.toString() + ")", { location: { origin: "https://wrong.example" }, window: {} });
    const { __nbError } = await injected("identify", null, null, true);
    assert.ok(__nbError?.message, name);
    await assert.rejects(injected("identify", null, null));
  }
});

test("background turns the envelope back into an error", async () => {
  const chrome = {
    scripting: { executeScript: async ({ args }) => [{ result: args[3] === true ? { __nbError: { message: "Claude HTTP 429", status: 429, retryAfterMs: 7 } } : null }] },
    runtime: { onMessage: { addListener() {} } },
  };
  const bg = { chrome, DEFAULT_CONCURRENCY: 4, importScripts() {} };
  for (const name of ["claude", "claude_duet", "gemini", "ai_studio", "chatgpt", "chatgpt_dots", "chatgpt_codex"]) bg[name] = () => {};
  runInNewContext(src("background.js") + "\nthis.invokeTab = invokeTab;", bg);
  await assert.rejects(bg.invokeTab({ id: 1, provider: {} }, "list"), e => e.status === 429 && e.retryAfterMs === 7);
});

test("network failures are retried and long operations get longer", async () => {
  const limiter = createServiceLimiter("claude", { networkWaitsMs: [1, 1] });
  let tries = 0;
  const value = await limiter.run(async () => {
    if (++tries < 3) throw Object.assign(Error("Failed to fetch"), { name: "TypeError" });
    return "ok";
  }, "read");
  assert.equal(value, "ok");
  tries = 0;
  await assert.rejects(limiter.run(async () => { tries++; throw Error("Failed to fetch"); }, "read"));
  assert.equal(tries, 3);
  tries = 0;
  await assert.rejects(limiter.run(async () => { tries++; throw TypeError("x is not a function"); }, "read"));
  assert.equal(tries, 1, "a code error is not a network error");
  assert.deepEqual([limiter.config.opTimeouts.list, limiter.config.opTimeouts.read], [290000, 290000]);
  const custom = createServiceLimiter("claude", { timeoutMs: 5, maxRetries: 0 });
  await assert.rejects(custom.run(() => new Promise(() => {}), "list"), /timed out after 5ms/);
});

test("identify keeps a network error retryable", async () => {
  const entry = { account: "u", tabs: [{ id: 1 }] };
  await assert.rejects(boundInvoke(entry, async () => { throw Error("Failed to fetch"); }, "list", "u"), /^Error: Failed to fetch$/);
  await assert.rejects(boundInvoke(entry, async () => { throw Error("Signed out"); }, "list", "u"), /no longer available \(Signed out\)/);
});

test("a 429 pauses only that account and survives a restart", async () => {
  let stored = {};
  const save = state => (stored = JSON.parse(JSON.stringify(state)));
  const entry = account => ({ provider: { key: "claude" }, account, tabs: [{ id: 1 }] });
  const accounts = new Map([["claude:a", entry("a")], ["claude:b", entry("b")]]);
  const ran = [];
  const batch = async ({ account }) => {
    ran.push(account);
    if (account === "a") throw Object.assign(Error("Claude HTTP 429"), { status: 429, retryAfterMs: 120000 });
    return { prepared: true, total: 0, done: 0 };
  };
  const options = { accounts, invoke: async () => {}, send: async () => ({ ok: true }), syncBatch: batch };
  await syncAccounts({ ...options, cooldowns: createCooldowns({}, save) });
  const until = stored["claude:a"].until;
  assert.ok(until - Date.now() > 110000 && !stored["claude:b"]);
  // A new service worker loads the stored state and does not call the provider.
  ran.length = 0;
  const { results } = await syncAccounts({ ...options, cooldowns: createCooldowns(stored, save) });
  assert.deepEqual(ran, ["b"]);
  assert.match(results.find(r => r.key === "claude:a").error, /Rate limited/);
  assert.equal(stored["claude:a"].until, until, "waiting does not lengthen the pause");
});

test("manifest may read google.com cookies with and without Secure", () => {
  const manifest = JSON.parse(src("manifest.json"));
  assert.ok(manifest.host_permissions.includes("*://google.com/*"));
});

// Three full Cyrillic Docs: over 1M characters together, far below 500,000 words.
test("compaction merges full documents up to the NotebookLM word limit", async () => {
  const { notebook } = await import("../notebooklm.mjs");
  const account = "123456789012345678901";
  const text = id => (id + " үг ".repeat(1) + "мэдээлэл ".repeat(100000)).trim();
  const sources = new Map(["s1", "s2", "s3"].map(id => [id, text(id)]));
  let merged = "";
  const rpc = {
    rLM1Ne: () => [["N", [...sources.keys()].map(id => [[id], "NB Pack " + id, [["doc-" + id]]]), "nb"]],
    hizoJc: ([[id]]) => [null, null, null, [id === "new" ? merged : sources.get(id)]],
    izAoDd: args => ((merged = args[0][0][1][1]), [[[["new"]]]]),
    tGMBJ: () => [],
  };
  const direct = {
    account,
    notebook: async () => ({ S06Grb: account, SNlM0e: "x", cfb2h: "b", FdrFJe: "s" }),
    request: async (url, init) => {
      const [[[method, args]]] = JSON.parse(init.body.get("f.req"));
      const reply = [["wrb.fr", method, JSON.stringify(rpc[method](JSON.parse(args)))]];
      return { ok: true, text: async () => JSON.stringify(reply) };
    },
  };
  const result = await notebook({ direct, googleAccount: account, notebookId: "nb", nblmOp: "compact", ownedSourceIds: ["s1", "s2", "s3"] });
  assert.equal(result.compacted, true);
  assert.equal(result.mergedCount, 3);
  assert.ok(merged.length > 2_000_000 && result.totalWords <= 450_000);
});
