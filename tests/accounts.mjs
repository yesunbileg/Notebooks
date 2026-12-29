import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import test from "node:test";

const source = name => readFileSync(new URL("../extension/" + name, import.meta.url), "utf8");
const { discoverAccounts, boundInvoke, syncAccounts } = runInNewContext(
  source("accounts.js") + "\n;({discoverAccounts,boundInvoke,syncAccounts})",
  { URL },
);
const syncBatch = runInNewContext("(" + source("sync.js") + ")");
const binary = new URL("../target/release/notebooks", import.meta.url).pathname;
const providers = Object.fromEntries(["claude", "gemini", "chatgpt"].map(key => [key + ".test", { key, name: key }]));

test("13 accounts across containers, duplicated tabs, real Rust checkpoints and account change", async () => {
  const root = mkdtempSync(join(tmpdir(), "nb-multi-account-"));
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  try {
    assert.equal(spawnSync(binary, ["setup"], { env }).status, 0);
    let tabs = [],
      identity = new Map(),
      service = new Map(),
      reads = [],
      lists = new Map();
    function tab(provider, id) {
      const tid = tabs.length + 1;
      // The extension tab objects deliberately have no container metadata.
      tabs.push({ id: tid, url: "https://" + provider + ".test/c/fixture" });
      identity.set(tid, id);
      service.set(tid, provider);
      return tid;
    }
    for (const [provider, num] of [
      ["claude", 4],
      ["gemini", 4],
      ["chatgpt", 5],
    ])
      for (let i = 0; i < num; i++) tab(provider, "account-" + i);
    const duplicate = tab("claude", "account-0");
    tab("gemini", null);
    const invoke = async (t, op, key, id) => {
      const actual = identity.get(t.id),
        provider = service.get(t.id);
      assert.equal(t.provider.key, provider);
      if (!actual) throw Error("signed out");
      if (op === "identify") return actual;
      if (op === "account-info") return { id: actual, label: "shared-label@example.test" };
      assert.equal(actual, key);
      const composite = provider + ":" + key;
      if (op === "memory")
        return provider === "chatgpt"
          ? {
              op: "memory",
              account: key,
              service: provider,
              entries: { saved_memory: "fixture", custom_instructions: "fixture" },
            }
          : provider === "gemini"
            ? { op: "memory", account: key, service: provider, entries: { saved_info: "fixture" } }
            : { op: "memory", account: key, service: provider, instructions: "fixture", memory: "fixture" };
      if (op === "list") {
        lists.set(composite, (lists.get(composite) || 0) + 1);
        return ["same-chat"];
      }
      if (op === "read") {
        reads.push([t.id, provider, key]);
        return {
          version: 1,
          service: provider,
          account: key,
          id,
          title: "Synthetic fixture",
          sourceCount: 1,
          files: 0,
          messages: [{ id: "same-message", role: "user", at: 1000, text: composite }],
        };
      }
      throw Error("unexpected op");
    };
    const send = data => {
      const b = Buffer.from(JSON.stringify(data)),
        n = Buffer.alloc(4);
      n.writeUInt32LE(b.length);
      const r = spawnSync(binary, ["native"], { env, input: Buffer.concat([n, b]) });
      assert.equal(r.status, 0);
      assert.equal(r.stdout.readUInt32LE(), r.stdout.length - 4);
      return JSON.parse(r.stdout.subarray(4));
    };
    const { accounts, unavailable } = await discoverAccounts(tabs, providers, invoke);
    assert.equal(accounts.size, 13);
    assert.equal(unavailable.length, 1);
    assert.equal(accounts.get("claude:account-0").tabs.length, 2);
    // First tab changed accounts after discovery. Use its verified duplicate only.
    identity.set(1, "someone-else");
    // A different account has no remaining eligible tab.
    identity.set(2, "someone-else");
    const args = { accounts, selected: "", resume: false, invoke, send, progress: () => {}, syncBatch };
    const result = await syncAccounts(args);
    assert.equal(result.results.filter(r => r.ok).length, 12);
    assert.equal(result.results.filter(r => !r.ok).length, 1);
    assert.equal(result.totals.new, 12);
    assert.ok(reads.some(r => r[0] === duplicate));
    assert.ok(!reads.some(r => r[0] === 1 || r[0] === 2));
    assert.equal(lists.size, 12);
    identity.set(2, "account-1");
    const resumed = await syncAccounts({ ...args, resume: true });
    assert.equal(resumed.results.filter(r => r.ok).length, 13);
    assert.equal(resumed.totals.new, 1);
    assert.ok([...lists.values()].every(n => n === 1));
    const again = await syncAccounts(args);
    assert.equal(again.totals.new, 0);
    assert.equal(again.totals.skipped, 13);
    const status = spawnSync(binary, ["status"], { env, encoding: "utf8" }).stdout;
    assert.match(status, /Conversations: 13\b/);
    assert.match(status, /Messages: 13\b/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
test("wrong account never receives an operation; unknown response is not retried", async () => {
  const entry = { account: "a", tabs: [{ id: 1 }, { id: 2 }] };
  let calls = [];
  const invoke = async (t, op) => {
    calls.push([t.id, op]);
    if (op === "identify") return "a";
    throw Error("unknown response");
  };
  await assert.rejects(boundInvoke(entry, invoke, "read", "b", "x"));
  assert.deepEqual(calls, []);
  await assert.rejects(boundInvoke(entry, invoke, "read", "a", "x"));
  assert.deepEqual(calls, [
    [1, "identify"],
    [1, "read"],
  ]);
});
