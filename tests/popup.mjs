// The shared runner survives a new process after interruption.
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import test from "node:test";
const source = readFileSync(new URL("../extension/sync.js", import.meta.url), "utf8");
const runner = () => runInNewContext("(" + source + ")");
test("bounded batches acknowledge only completed chats and resume without listing again", async () => {
  const account = "account",
    service = "claude";
  let job = { run: null },
    offline = true,
    reads = [],
    lists = 0;
  const invoke = async (op, key, item) => {
    assert.equal(key, account);
    if (op === "memory") return { op: "memory", account, service };
    if (op === "list") {
      lists++;
      return ["a", "b", "c"];
    }
    if (op === "read") {
      reads.push(item);
      return {
        id: item,
        account,
        service,
        messages: [{}],
        sourceCount: 1,
        files: item === "b" ? 1 : 0,
        refs: item === "b" ? [{ cid: item }] : [],
      };
    }
    if (op === "file") return { id: item.cid, account, service, op: "file", sha: "abc" };
    throw Error("unexpected");
  };
  const send = async data => {
    assert.equal(data.account, account);
    assert.equal(data.service, service);
    switch (data.op) {
      case "sync-state":
        return { ...job, ok: true };
      case "sync-start":
        job = { run: 1, total: 3, done: 0, pending: [...data.items], prepared: false };
        return { ...job, ok: true };
      case "sync-ack":
        assert.equal(data.run, 1);
        job.pending = job.pending.filter(x => x !== data.id);
        job.done++;
        return { ok: true };
      case "sync-finish":
        assert.equal(job.done, 3);
        job.prepared = true;
        return { ok: true, built: 1, documents: 1 };
      case "file":
        return { ok: !offline, id: "abc", linked: 1 };
      default:
        return { ok: true, new: 0, changed: 0, skipped: 1 };
    }
  };
  const args = { service, account, invoke, send, limit: 1 };
  assert.equal((await runner()(args)).done, 1);
  await assert.rejects(runner()(args));
  assert.equal(job.done, 1);
  offline = false;
  assert.equal((await runner()(args)).done, 2);
  assert.equal((await runner()(args)).prepared, true);
  assert.equal((await runner()(args)).attempted, 0);
  assert.deepEqual(reads, ["a", "b", "b", "c"]);
  assert.equal(lists, 1);
});
