import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = name => readFileSync(new URL("../extension/" + name, import.meta.url), "utf8");
const syncBatch = vm.runInThisContext("(" + source("sync.js") + ")");

function job(ids) {
  const acked = [];
  const send = async data => {
    if (data.op === "sync-state") return { ok: true, run: 1, total: ids.length, done: 0, pending: ids, prepared: false };
    if (data.op === "sync-ack") acked.push(data.id);
    if (data.op === "sync-finish") return { ok: true, built: 0 };
    return { ok: true, new: 1, changed: 0, skipped: 0 };
  };
  return { acked, send };
}
const chat = id => ({ id, account: "a", service: "claude", messages: [{}], refs: [], files: 0 });

test("a batch imports two chats at a time", async () => {
  const { acked, send } = job(["1", "2", "3", "4", "5", "6"]);
  let active = 0,
    peak = 0;
  const invoke = async (op, account, id) => {
    peak = Math.max(peak, ++active);
    await new Promise(resolve => setTimeout(resolve, 5));
    active--;
    return chat(id);
  };
  const report = await syncBatch({ service: "claude", account: "a", invoke, send, limit: 6, parallel: 2 });
  assert.equal(peak, 2);
  assert.equal(report.done, 6);
  assert.equal(report.prepared, true);
  assert.equal(acked.length, 6);
});

test("a fatal error stops the batch after the chats already started", async () => {
  const { acked, send } = job(["1", "2", "3", "4"]);
  const started = [];
  const invoke = async (op, account, id) => {
    started.push(id);
    if (id === "1") throw Error("Account switched");
    await new Promise(resolve => setTimeout(resolve, 5));
    return chat(id);
  };
  await assert.rejects(
    syncBatch({ service: "claude", account: "a", invoke, send, failures: new Map(), limit: 4, parallel: 2 }),
    /Account switched/,
  );
  assert.deepEqual(started, ["1", "2"]);
  assert.deepEqual(acked, ["2"]);
});

test("claude reuses the account check for 5 s but always rechecks after reading", async () => {
  const org = "11111111-1111-1111-1111-111111111111";
  let user = "u1",
    boots = 0,
    now = 1000;
  const context = vm.createContext({
    window: {},
    location: { origin: "https://claude.ai" },
    URL,
    AbortSignal,
    Date: { now: () => now, parse: Date.parse },
    performance: {
      getEntriesByType: () => [
        { name: `https://claude.ai/edge-api/bootstrap/${org}/app_start` },
        { name: `https://claude.ai/api/organizations/${org}/chat_conversations_v2?limit=30` },
      ],
    },
    fetch: async input => {
      const path = new URL(input.toString(), "https://claude.ai").pathname;
      let body = path.endsWith("/melange/list") ? { data: [] } : { memory: "m" };
      if (path.endsWith("app_start")) {
        boots++;
        body = { account: { uuid: user, memberships: [{ organization: { uuid: org } }] } };
      } else if (path === "/api/account_profile") body = { conversation_preferences: null };
      return { ok: true, status: 200, headers: { get: () => "application/json" }, json: async () => body };
    },
  });
  const claude = vm.runInContext("(" + source("claude.js") + ")", context);

  const key = await claude("identify");
  assert.equal(await claude("identify"), key);
  assert.equal(boots, 1);
  await claude("memory", key);
  assert.equal(boots, 2, "only the check after reading");

  // The account changes while the cached answer is still young.
  user = "u2";
  await assert.rejects(claude("memory", key), /Account switched/);
  assert.equal(await claude("identify"), "u2/" + org);

  now += 5000;
  const before = boots;
  await claude("identify");
  assert.equal(boots, before + 1);
});
