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
  accounts.push(
    {service:"ai_studio", key:"ai_studio:account-2", account:"account-2"},
    {service:"claude_duet", key:"claude_duet:account-3", account:"account-3"},
    {service:"chatgpt", key:"chatgpt:workspace", account:"workspace"},
    {service:"chatgpt_codex", key:"chatgpt_codex:user/workspace", account:"user/workspace"},
  );
  const sent = [];
  const captureRequests = [];
  const notebookLmAccount = {
    key: "notebooklm:112500568870931607709:incognito-store",
    account: "112500568870931607709",
    label: "160709 · Incognito",
    incognito: true,
    tabCount: 1,
  };
  let update;
  const runtime = {
    onMessage: { addListener(fn) { update = fn; } },
    async sendMessage(msg) {
      if (msg.type === "refresh") return {
        ok: true, accounts, notebookLmAccounts: [notebookLmAccount], notebookLmUnavailable: 0, concurrency: 4,
      };
      if (msg.type === "nblm-status") return { ok: true, noteCount: 123, sourceCount: 19 };
      if (msg.type === "capture-session") {
        captureRequests.push(msg);
        return { ok: true, account: notebookLmAccount.account, incognito: true, cookieCount: 19 };
      }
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
  assert.equal(els.google.children.length, 6);
  assert.equal(els.anthropic.children.length, 6);
  assert.equal(els.openai.children.length, 2);
  assert.equal(els.action.textContent, "Sync 9 accounts");
  assert.equal(els["notebooklm-account"].value, "");
  assert.equal(els.session.disabled, true);
  els["notebooklm-account"].value = notebookLmAccount.key;
  els["notebooklm-account"].onchange();
  assert.equal(els.session.disabled, false);
  await els.session.onclick();
  assert.equal(captureRequests.length, 1);
  assert.equal(captureRequests[0].type, "capture-session");
  assert.equal(captureRequests[0].selected, notebookLmAccount.key);
  assert.match(els.report.textContent, /Incognito.*607709.*19 cookies/);
  els.toggle.onclick();
  assert.equal(els.sync.disabled, true);
  assert.equal(els.toggle.textContent, "Select all");
  accounts[0].capabilities = { memory: false };
  els.anthropic.value = "anthropic:account-0";
  els.anthropic.onchange();
  assert.equal(els.memory.disabled, true);
  assert.match(els.hint.textContent, /Memory unavailable/);
  assert.match(els.nblm.textContent, /123\/500 notes.*19\/50 sources/);
  els.google.value = "google:account-2";
  els.google.onchange();
  assert.equal(els.action.textContent, "Sync 2 accounts");
  assert.equal(els.memory.disabled, false);
  await els.refresh.onclick();
  assert.equal(els.google.value, "google:account-2");
  assert.equal(els.anthropic.value, "anthropic:account-0");
  assert.equal(els.openai.value, "skip");
  for (const name of ["sync", "resume", "memory"]) {
    await els[name].onclick();
    assert.ok([els.google, els.openai, els.anthropic].every(e => e.disabled));
    assert.equal(els.actions.hidden, true);
    assert.equal(els["background-note"].hidden, false);
    assert.deepEqual([...sent.at(-1).selectedKeys], [accounts[0].key, accounts[6].key, accounts[8].key]);
    assert.match(els.report.textContent, /metadata only 3/);
    update({ type: "nb-state", state: { running: false, message: "Finished" } });
    assert.equal(els.google.disabled, false);
  }
  assert.deepEqual(sent.map(s => s.type), ["start", "resume", "memory"]);
  assert.equal(els.report.textContent, "Finished");
  assert.equal(els.actions.hidden, false);
  accounts.splice(8, 1);
  accounts.splice(6, 1);
  await els.refresh.onclick();
  assert.equal(els.google.value, "skip");
  assert.equal(els.action.textContent, "Sync 1 account");
  els.toggle.onclick();
  els.toggle.onclick();
  assert.equal(els.action.textContent, "Sync 8 accounts");
  accounts.length = 0;
  await els.refresh.onclick();
  assert.equal(els.sync.disabled, true);
  assert.equal(els.refresh.disabled, false);
  assert.equal(els.status.textContent, "NotebookLM connected");
});
