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

test("popup keeps the selected account across Sync, Resume and Memory and shows partial files", async () => {
  const html = readFileSync(new URL("../extension/popup.html", import.meta.url), "utf8");
  class Element {
    value = "";
    children = [];
    add(item) { this.children.push(item); }
    replaceChildren(...items) { this.children = items; }
    append(...items) { this.children.push(...items); }
    appendChild(item) { this.add(item); }
    removeAttribute(key) { delete this[key]; }
  }
  const els = Object.fromEntries(Array.from(html.matchAll(/id="([^"]+)"/g), m => [m[1], new Element()]));
  const accounts = Array.from({ length: 8 }, (_, i) => {
    const service = i < 4 ? "claude" : "gemini";
    const account = "account-" + (i % 4);
    return { key: service + ":" + account, service, account, tabCount: 1, icon: service + ".png" };
  });
  const sent = [];
  let update;
  const runtime = {
    onMessage: { addListener(fn) { update = fn; } },
    async sendMessage(msg) {
      if (msg.type === "refresh") return { ok: true, accounts, concurrency: 4 };
      if (msg.type === "nblm-status") return { ok: true, sourceCount: 19, live: false };
      sent.push(msg);
      return { ok: true, state: { running: true, totalAccounts: 1, totals: { filesPending: 3 } } };
    },
  };
  await runInNewContext(readFileSync(new URL("../extension/popup.js", import.meta.url), "utf8"), {
    chrome: { runtime },
    document: { getElementById: id => els[id], createElement: () => new Element() },
    Option: class { constructor(text, value) { Object.assign(this, { text, value }); } },
  });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(els.accounts.children.length, 9);
  assert.equal(els.action.textContent, "Sync all accounts");
  assert.equal(els.session.disabled, true);
  accounts[0].capabilities = { memory: false };
  els.accounts.value = accounts[0].key;
  els.accounts.onchange();
  assert.equal(els.memory.disabled, true);
  assert.match(els.hint.textContent, /Memory unavailable/);
  assert.match(els.nblm.textContent, /19\/50.*cached/);
  els.accounts.value = accounts[6].key;
  els.accounts.onchange();
  assert.equal(els["provider-icon"].src, "gemini.png");
  assert.equal(els.action.textContent, "Sync account");
  assert.equal(els.memory.disabled, false);
  await els.refresh.onclick();
  assert.equal(els.accounts.value, accounts[6].key);
  for (const name of ["sync", "resume", "memory"]) {
    await els[name].onclick();
    assert.equal(els.accounts.disabled, true);
    assert.equal(els.actions.hidden, true);
    assert.equal(els["background-note"].hidden, false);
    assert.equal(sent.at(-1).selected, accounts[6].key);
    assert.match(els.report.textContent, /metadata only 3/);
    update({ type: "nb-state", state: { running: false, message: "Finished" } });
    assert.equal(els.accounts.disabled, false);
  }
  assert.deepEqual(sent.map(s => s.type), ["start", "resume", "memory"]);
  assert.equal(els.report.textContent, "Finished");
  assert.equal(els.actions.hidden, false);
  accounts.length = 0;
  await els.refresh.onclick();
  assert.equal(els.sync.disabled, true);
  assert.equal(els.refresh.disabled, false);
  assert.equal(els.status.textContent, "No accounts yet");
});
