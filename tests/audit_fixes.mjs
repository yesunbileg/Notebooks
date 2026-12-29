import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import test from "node:test";

const load = rel => readFileSync(new URL(rel, import.meta.url), "utf8");

test("discoverAccounts skips experimental providers unless opted in", async () => {
  const code = load("../extension/accounts.js");
  const ctx = { URL, Map, Set, Date, Promise, Error, Number, Math, String, Array, Object, setTimeout, clearTimeout };
  runInNewContext(code, ctx);
  const tabs = [{ id: 1, url: "https://chatgpt.com/" }];
  const providers = {
    "chatgpt.com": [
      { key: "chatgpt", name: "ChatGPT" },
      { key: "chatgpt_dots", name: "ChatGPT Dots", experimental: true },
    ],
  };
  const invoke = async tab => ({ id: tab.provider.key + "-acc", label: "" });
  const def = await ctx.discoverAccounts(tabs, providers, invoke);
  assert.deepEqual([...def.accounts.keys()], ["chatgpt:chatgpt-acc"]);
  const opt = await ctx.discoverAccounts(tabs, providers, invoke, { includeExperimental: true });
  assert.deepEqual([...opt.accounts.keys()].sort(), ["chatgpt:chatgpt-acc", "chatgpt_dots:chatgpt_dots-acc"]);
});

test("claude and claude_duet isolate chunked transfers on the same window", async () => {
  const org = "11111111-1111-1111-1111-111111111111";
  const acct = "22222222-2222-2222-2222-222222222222";
  const cid1 = "33333333-3333-3333-3333-333333333333";
  const cid2 = "44444444-4444-4444-4444-444444444444";
  const size = 4 * 1024 * 1024 + 5;
  const payloadA = new Uint8Array(size).fill(65);
  const payloadB = new Uint8Array(size).fill(66);
  const sharedWindow = {};
  let tokenSeq = 0;

  class FakeFileReader {
    readAsDataURL(blob) {
      queueMicrotask(async () => {
        const buf = Buffer.from(await blob.arrayBuffer());
        this.result = "data:application/octet-stream;base64," + buf.toString("base64");
        this.onload();
      });
    }
  }
  const sandbox = {
    window: sharedWindow,
    location: { origin: "https://claude.ai" },
    URL,
    Blob,
    Uint8Array,
    Array,
    Object,
    Number,
    Date,
    Error,
    Promise,
    Set,
    Math,
    JSON,
    String,
    AbortSignal,
    FileReader: FakeFileReader,
    crypto: { randomUUID: () => "tok-" + ++tokenSeq, subtle: globalThis.crypto.subtle },
    performance: {
      getEntriesByType: () => [
        { name: `https://claude.ai/edge-api/bootstrap/${org}/app_start` },
        { name: `https://claude.ai/api/organizations/${org}/chat_conversations_v2` },
      ],
    },
    fetch: async url => {
      const s = String(url);
      if (s.includes("/app_start")) {
        return new Response(JSON.stringify({ account: { uuid: acct, memberships: [{ organization: { uuid: org } }] } }), {
          headers: { "content-type": "application/json" },
        });
      }
      if (s.includes(cid1)) return new Response(payloadA, { status: 200 });
      if (s.includes(cid2)) return new Response(payloadB, { status: 200 });
      throw Error("unexpected url " + s);
    },
  };
  runInNewContext(load("../extension/claude.js") + "\n" + load("../extension/claude_duet.js"), sandbox);
  const key = `${acct}/${org}`;
  const f1 = await sandbox.claude("file", key, {
    cid: cid1,
    mid: "m1",
    name: "a.bin",
    size,
    at: 1000,
    path: "/mnt/user-data/uploads/a.bin",
  });
  const f2 = await sandbox.claude_duet("file", key, {
    cid: cid2,
    mid: "m2",
    name: "b.bin",
    size,
    at: 1000,
    path: "/mnt/user-data/uploads/b.bin",
  });
  const c1 = await sandbox.claude("file-chunk", key, { transfer: f1.transfer, offset: 4 * 1024 * 1024 });
  const c2 = await sandbox.claude_duet("file-chunk", key, { transfer: f2.transfer, offset: 4 * 1024 * 1024 });
  assert.deepEqual(Buffer.from(c1.data, "base64"), Buffer.from([65, 65, 65, 65, 65]));
  assert.deepEqual(Buffer.from(c2.data, "base64"), Buffer.from([66, 66, 66, 66, 66]));
  assert.equal(Object.keys(sharedWindow.__notebooksTransfers).length, 0);
});

test("chatgpt caches identify, keeps memory status, and preserves null-timestamp tree order", async () => {
  let sessionCalls = 0;
  let acctCalls = 0;
  const sandbox = {
    window: {},
    location: { origin: "https://chatgpt.com" },
    URL,
    Map,
    Set,
    Array,
    Object,
    Number,
    Date,
    Error,
    Promise,
    Math,
    JSON,
    String,
    AbortSignal,
    setTimeout,
    clearTimeout,
    fetch: async url => {
      const s = String(url);
      if (s.includes("/api/auth/session")) {
        sessionCalls++;
        return new Response(
          JSON.stringify({ accessToken: "t", account: { id: "acct1" }, user: { id: "u1", email: "e@x" } }),
          { headers: { "content-type": "application/json" } },
        );
      }
      if (s.includes("/accounts/check/")) {
        acctCalls++;
        return new Response(
          JSON.stringify({ accounts: { a: { account: { account_id: "acct1", is_deactivated: false } } } }),
          { headers: { "content-type": "application/json" } },
        );
      }
      if (s.includes("/memories")) {
        return new Response(JSON.stringify({ memories: [{ id: "m1", status: "warm", content: "hi" }] }), {
          headers: { "content-type": "application/json" },
        });
      }
      if (s.includes("/user_system_messages")) {
        return new Response(JSON.stringify({ enabled: true, about_user_message: "", about_model_message: "" }), {
          headers: { "content-type": "application/json" },
        });
      }
      if (s.includes("/backend-api/conversation/c1")) {
        return new Response(
          JSON.stringify({
            conversation_id: "c1",
            title: "Tree",
            mapping: {
              root: { id: "root", parent: null, children: ["n1"], message: null },
              n1: {
                id: "n1",
                parent: "root",
                children: ["n2"],
                message: { id: "n1", author: { role: "user" }, create_time: 100, content: { content_type: "text", parts: ["first"] } },
              },
              n2: {
                id: "n2",
                parent: "n1",
                children: ["n3"],
                message: { id: "n2", author: { role: "assistant" }, create_time: null, content: { content_type: "text", parts: ["middle"] } },
              },
              n3: {
                id: "n3",
                parent: "n2",
                children: [],
                message: { id: "n3", author: { role: "user" }, create_time: 200, content: { content_type: "text", parts: ["last"] } },
              },
            },
          }),
          { headers: { "content-type": "application/json" } },
        );
      }
      throw Error("unexpected " + s);
    },
  };
  runInNewContext(load("../extension/chatgpt.js"), sandbox);
  assert.equal(await sandbox.chatgpt("identify"), "acct1");
  assert.equal(await sandbox.chatgpt("identify"), "acct1");
  assert.equal(sessionCalls, 1);
  assert.equal(acctCalls, 1);
  const mem = await sandbox.chatgpt("memory", "acct1");
  assert.match(mem.entries.saved_memory, /\[m1 warm\]/);
  const conv = await sandbox.chatgpt("read", "acct1", "c1");
  assert.deepEqual(
    Array.from(conv.messages, m => m.id),
    ["n1", "n2", "n3"],
  );
});

test("chatgpt_dots and chatgpt_codex skip system/tool roles instead of relabeling as assistant", async () => {
  const mkSandbox = (path, payload) => ({
    window: {},
    location: { origin: "https://chatgpt.com" },
    URL,
    Set,
    Array,
    Object,
    Number,
    Date,
    Error,
    Promise,
    Math,
    JSON,
    String,
    AbortSignal,
    fetch: async url => {
      const s = String(url);
      if (s.includes("/api/auth/session")) {
        return new Response(JSON.stringify({ accessToken: "t", account: { id: "a1" }, user: { id: "u1" } }), {
          headers: { "content-type": "application/json" },
        });
      }
      if (s.includes("/wham/accounts/check")) {
        return new Response(JSON.stringify({ accounts: [{ id: "a1", is_deactivated: false }] }), {
          headers: { "content-type": "application/json" },
        });
      }
      if (s.includes("/accounts/check/")) {
        return new Response(JSON.stringify({ accounts: { a1: {} } }), { headers: { "content-type": "application/json" } });
      }
      if (s.includes(path)) {
        return new Response(JSON.stringify(payload), { headers: { "content-type": "application/json" } });
      }
      throw Error("unexpected " + s);
    },
  });
  const dotsSb = mkSandbox("/backend-api/dots/d1", {
    id: "d1",
    title: "D",
    messages: [
      { id: "s", role: "system", text: "sys", created_at: 1000 },
      { id: "t", role: "tool", text: "tl", created_at: 2000 },
      { id: "u", role: "user", text: "hi", created_at: 3000 },
      { id: "a", role: "assistant", text: "yo", created_at: 4000 },
    ],
  });
  runInNewContext(load("../extension/chatgpt_dots.js"), dotsSb);
  const d = await dotsSb.chatgpt_dots("read", "u1/a1", "d1");
  assert.deepEqual(
    Array.from(d.messages, m => [m.id, m.role]),
    [
      ["u", "user"],
      ["a", "assistant"],
    ],
  );
  const codexSb = mkSandbox("/backend-api/wham/tasks/t1", {
    id: "t1",
    title: "C",
    turns: [
      { id: "s", role: "system", text: "sys", created_at: 1000 },
      { id: "t", role: "tool", text: "tl", created_at: 2000 },
      { id: "u", role: "user", text: "hi", created_at: 3000 },
      { id: "a", role: "assistant", text: "yo", created_at: 4000 },
    ],
  });
  runInNewContext(load("../extension/chatgpt_codex.js"), codexSb);
  const c = await codexSb.chatgpt_codex("read", "u1/a1", "t1");
  assert.deepEqual(
    Array.from(c.messages, m => [m.id, m.role]),
    [
      ["u", "user"],
      ["a", "assistant"],
    ],
  );
});

test("unreadable chats stay pending while memory failure and retries do not starve later chats", async () => {
  const syncBatch = runInNewContext("(" + load("../extension/sync.js") + ")");
  const failures = new Map();
  const pending = new Set(["bad", "next", "last"]);
  let run = null;
  const send = async ({ op, id }) => {
    if (op === "sync-start") run = 1;
    if (op === "sync-ack") pending.delete(id);
    if (op === "sync-finish") assert.equal(pending.size, 0);
    return { ok: true, run, pending: [...pending], done: 3 - pending.size, total: 3 };
  };
  const invoke = async (op, account, id) => {
    if (op === "memory") throw Error("offline");
    if (op === "list") return [...pending];
    if (id === "bad" && failures.size === 0) throw Error("missing");
    return { service: "claude", account, id, sourceCount: 0, messages: [], files: 0 };
  };
  const opts = { invoke, send, failures, limit: 2, service: "claude", account: "a" };
  assert.equal((await syncBatch(opts)).done, 1);
  assert.equal(failures.memory, "offline");
  await assert.rejects(syncBatch(opts), /bad.*missing/);
  assert.deepEqual([...pending], ["bad"]);
  assert.equal((await syncBatch({ ...opts, failures: new Map() })).prepared, true);
});
