import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import test from "node:test";

const src = name => readFileSync(new URL("../extension/" + name, import.meta.url), "utf8");
const loadAccounts = (extra = {}) =>
  runInNewContext(
    src("accounts.js") +
      "\n;({discoverAccounts,boundInvoke,syncAccounts,syncMemoryAccounts,createServiceLimiter,clampConcurrency,DEFAULT_CONCURRENCY,DEFAULT_FILE_CONCURRENCY,interleaveByService,getCapabilities})",
    { URL, setTimeout, clearTimeout, Date, Math, ...extra },
  );
const loadSync = () => runInNewContext("(" + src("sync.js") + ")");

test("parallel pool runs every account by default, respects an explicit limit and starts next account immediately", async () => {
  const { syncAccounts, DEFAULT_CONCURRENCY } = loadAccounts();
  assert.equal(DEFAULT_CONCURRENCY, 64);
  const syncBatch = loadSync();
  const accounts = new Map();
  for (const [svc, n] of [
    ["claude", 4],
    ["gemini", 4],
    ["chatgpt", 5],
  ]) {
    for (let i = 0; i < n; i++) {
      const acc = "acc-" + i;
      accounts.set(svc + ":" + acc, {
        provider: { key: svc, name: svc },
        account: acc,
        label: acc,
        tabs: [{ id: accounts.size + 1, provider: { key: svc } }],
      });
    }
  }
  let inFlight = 0,
    maxInFlight = 0;
  const invoke = async (tab, op, key, id) => {
    if (op === "identify") return [...accounts.values()].find(a => a.tabs[0].id === tab.id)?.account;
    if (op === "memory") return { op: "memory", service: tab.provider.key, account: key };
    if (op === "list") return ["chat-1"];
    if (op === "read") {
      inFlight++;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise(r => setTimeout(r, 25));
      inFlight--;
      return {
        version: 1,
        service: tab.provider.key,
        account: key,
        id,
        title: "T",
        sourceCount: 1,
        files: 0,
        messages: [{ id: "m1", role: "user", at: 1000, text: "hi" }],
      };
    }
    throw Error("unexpected op " + op);
  };
  const jobs = new Map();
  const send = async data => {
    const k = data.service + ":" + data.account;
    if (data.op === "sync-state") return { ok: true, ...(jobs.get(k) || { run: null }) };
    if (data.op === "sync-start") {
      const j = { run: 1, total: data.items.length, done: 0, pending: [...data.items], prepared: false };
      jobs.set(k, j);
      return { ok: true, ...j };
    }
    if (data.op === "sync-ack") {
      const j = jobs.get(k);
      j.pending = j.pending.filter(x => x !== data.id);
      j.done++;
      return { ok: true };
    }
    if (data.op === "sync-finish") {
      jobs.get(k).prepared = true;
      return { ok: true, built: 1, documents: 1 };
    }
    return { ok: true, new: 1, changed: 0, skipped: 0 };
  };
  const res = await syncAccounts({
    accounts,
    selected: "",
    resume: false,
    invoke,
    send,
    syncBatch,
    concurrency: 4,
    serviceLimits: {
      claude: { maxConcurrent: 4, baseBackoffMs: 10 },
      gemini: { maxConcurrent: 4, baseBackoffMs: 10 },
      chatgpt: { maxConcurrent: 4, baseBackoffMs: 10 },
    },
  });
  assert.equal(res.results.filter(r => r.ok).length, 13);
  assert.equal(maxInFlight, 4);
  assert.equal(res.totals.new, 13);
});

test("rate limit recovery is scoped per service and does not block other services", async () => {
  const { syncAccounts } = loadAccounts();
  const syncBatch = loadSync();
  const accounts = new Map([
    [
      "claude:a",
      { provider: { key: "claude" }, account: "a", label: "a", tabs: [{ id: 1, provider: { key: "claude" } }] },
    ],
    [
      "gemini:b",
      { provider: { key: "gemini" }, account: "b", label: "b", tabs: [{ id: 2, provider: { key: "gemini" } }] },
    ],
  ]);
  let claudeHits = 0,
    geminiFinishedBeforeClaudeRetry = false,
    claudeDone = false;
  const invoke = async (tab, op, key, id) => {
    if (op === "identify") return [...accounts.values()].find(a => a.tabs[0].id === tab.id)?.account;
    if (op === "memory") return { op: "memory", service: tab.provider.key, account: key };
    if (op === "list") return ["c1"];
    if (op === "read") {
      if (tab.provider.key === "claude" && claudeHits === 0) {
        claudeHits++;
        const err = new Error("HTTP 429 Too Many Requests");
        err.status = 429;
        err.retryAfterMs = 60;
        throw err;
      }
      if (tab.provider.key === "gemini" && !claudeDone) geminiFinishedBeforeClaudeRetry = true;
      if (tab.provider.key === "claude") claudeDone = true;
      return {
        version: 1,
        service: tab.provider.key,
        account: key,
        id,
        title: "T",
        sourceCount: 1,
        files: 0,
        messages: [{ id: "m1", role: "user", at: 1000, text: "hi" }],
      };
    }
    throw Error("unexpected");
  };
  const jobs = new Map();
  const send = async data => {
    const k = data.service + ":" + data.account;
    if (data.op === "sync-state") return { ok: true, ...(jobs.get(k) || { run: null }) };
    if (data.op === "sync-start") {
      const j = { run: 1, total: 1, done: 0, pending: ["c1"], prepared: false };
      jobs.set(k, j);
      return { ok: true, ...j };
    }
    if (data.op === "sync-ack") {
      jobs.get(k).done = 1;
      jobs.get(k).pending = [];
      return { ok: true };
    }
    if (data.op === "sync-finish") {
      jobs.get(k).prepared = true;
      return { ok: true, built: 1, documents: 1 };
    }
    return { ok: true, new: 1, changed: 0, skipped: 0 };
  };
  const res = await syncAccounts({
    accounts,
    invoke,
    send,
    syncBatch,
    concurrency: 2,
    serviceLimits: { claude: { baseBackoffMs: 20, maxRetries: 2 }, gemini: { baseBackoffMs: 20, maxRetries: 2 } },
  });
  assert.equal(
    res.results.every(r => r.ok),
    true,
  );
  assert.equal(res.serviceStats.claude.rateLimitHits, 1);
  assert.equal(res.serviceStats.gemini.rateLimitHits, 0);
  assert.equal(geminiFinishedBeforeClaudeRetry, true);
});

test("tainted switched tab is never called again for that account", async () => {
  const { boundInvoke } = loadAccounts();
  const entry = { account: "a", tabs: [{ id: 1 }, { id: 2 }] };
  const tainted = new Set();
  const calls = [];
  const invoke = async (tab, op) => {
    calls.push([tab.id, op]);
    if (op === "identify") return tab.id === 1 ? "other" : "a";
    return "ok-from-" + tab.id;
  };
  assert.equal(await boundInvoke(entry, invoke, "read", "a", "c1", tainted), "ok-from-2");
  assert.equal(await boundInvoke(entry, invoke, "read", "a", "c2", tainted), "ok-from-2");
  assert.deepEqual(calls, [
    [1, "identify"],
    [2, "identify"],
    [2, "read"],
    [2, "identify"],
    [2, "read"],
  ]);
});

test("parallel memory sync isolates failures and runs concurrently", async () => {
  const { syncMemoryAccounts } = loadAccounts();
  const accounts = new Map([
    [
      "claude:1",
      { provider: { key: "claude" }, account: "1", label: "1", tabs: [{ id: 1, provider: { key: "claude" } }] },
    ],
    [
      "gemini:2",
      { provider: { key: "gemini" }, account: "2", label: "2", tabs: [{ id: 2, provider: { key: "gemini" } }] },
    ],
    [
      "chatgpt:3",
      { provider: { key: "chatgpt" }, account: "3", label: "3", tabs: [{ id: 3, provider: { key: "chatgpt" } }] },
    ],
  ]);
  const invoke = async (tab, op, key) => {
    if (op === "identify")
      return tab.id === 2 ? "wrong" : [...accounts.values()].find(a => a.tabs[0].id === tab.id)?.account;
    return { op: "memory", service: tab.provider.key, account: key };
  };
  const res = await syncMemoryAccounts({
    accounts,
    invoke,
    send: async () => ({ ok: true, revisions: 1, parts: 1 }),
    concurrency: 3,
  });
  assert.equal(res.filter(r => r.ok).length, 2);
  assert.equal(res.filter(r => !r.ok).length, 1);
  assert.match(res.find(r => !r.ok).error, /Account switched/);
});

test("files download side by side, capped per account", async () => {
  const { syncAccounts } = loadAccounts();
  const syncBatch = loadSync();
  const accounts = new Map();
  for (let i = 0; i < 4; i++) {
    accounts.set("claude:a" + i, {
      provider: { key: "claude" },
      account: "a" + i,
      label: "a" + i,
      tabs: [{ id: i + 1, provider: { key: "claude" } }],
    });
  }
  let fileInFlight = 0,
    maxFileInFlight = 0;
  const perAccount = new Map();
  let maxPerAccount = 0;
  const invoke = async (tab, op, key, id) => {
    if (op === "identify") return [...accounts.values()].find(a => a.tabs[0].id === tab.id)?.account;
    if (op === "memory") return { op: "memory", service: "claude", account: key };
    if (op === "list") return ["c1"];
    if (op === "read")
      return {
        version: 1,
        service: "claude",
        account: key,
        id,
        title: "T",
        sourceCount: 1,
        files: 3,
        refs: [1, 2, 3].map(n => ({ cid: id, path: "f" + n })),
        messages: [{ id: "m1", role: "user", at: 1000, text: "hi" }],
      };
    if (op === "file") {
      fileInFlight++;
      maxFileInFlight = Math.max(maxFileInFlight, fileInFlight);
      perAccount.set(key, (perAccount.get(key) || 0) + 1);
      maxPerAccount = Math.max(maxPerAccount, perAccount.get(key));
      await new Promise(r => setTimeout(r, 30));
      perAccount.set(key, perAccount.get(key) - 1);
      fileInFlight--;
      return { id: id.cid, service: "claude", account: key, op: "file", sha: "0123456789abcdef" };
    }
    throw Error("unexpected " + op);
  };
  const jobs = new Map();
  const send = async data => {
    const k = data.service + ":" + data.account;
    if (data.op === "sync-state") return { ok: true, ...(jobs.get(k) || { run: null }) };
    if (data.op === "sync-start") {
      const j = { run: 1, total: 1, done: 0, pending: ["c1"], prepared: false };
      jobs.set(k, j);
      return { ok: true, ...j };
    }
    if (data.op === "sync-ack") {
      jobs.get(k).done = 1;
      jobs.get(k).pending = [];
      return { ok: true };
    }
    if (data.op === "sync-finish") {
      jobs.get(k).prepared = true;
      return { ok: true, built: 1, documents: 1 };
    }
    if (data.op === "file") return { ok: true, id: "0123456789ab", linked: 1 };
    return { ok: true, new: 1, changed: 0, skipped: 0 };
  };
  const res = await syncAccounts({ accounts, invoke, send, syncBatch, concurrency: 4, fileConcurrency: 2 });
  assert.equal(
    res.results.every(r => r.ok),
    true,
  );
  assert.equal(maxPerAccount, 2);
  assert.ok(maxFileInFlight > 2, "accounts do not wait for each other");
});

test("background worker continues sync when popup closes and restores state on reopen", async () => {
  let listener = null;
  const storage = new Map();
  const chrome = {
    tabs: { query: async () => [
      { id: 10, url: "https://claude.ai/c/1" },
      { id: 11, url: "https://gemini.google.com/app" },
    ] },
    scripting: {
      executeScript: async ({ func, args: [op, key, id] }) => {
        const svc = func.name || "claude";
        if (op === "account-info") return [{ result: { id: "acc-live", label: "live@test" } }];
        if (op === "identify") return [{ result: "acc-live" }];
        if (op === "memory") return [{ result: { op: "memory", service: svc, account: key } }];
        if (op === "list") return [{ result: ["c1"] }];
        if (op === "read") {
          await new Promise(r => setTimeout(r, 40));
          return [
            {
              result: {
                version: 1,
                service: svc,
                account: key,
                id,
                title: "T",
                sourceCount: 1,
                files: 0,
                messages: [{ id: "m1", role: "user", at: 1000, text: "hi" }],
              },
            },
          ];
        }
        return [{ result: null }];
      },
    },
    runtime: {
      sendNativeMessage: async (_host, data) => {
        if (data.op === "sync-state") return { ok: true, run: null };
        if (data.op === "sync-start") return { ok: true, run: 1, total: 1, done: 0, pending: ["c1"], prepared: false };
        if (data.op === "sync-ack") return { ok: true };
        if (data.op === "sync-finish") return { ok: true, built: 1, documents: 1 };
        return { ok: true, new: 1, changed: 0, skipped: 0 };
      },
      // Popup closed -> sendMessage rejects
      sendMessage: async () => {
        throw Error("Receiving end does not exist");
      },
      onMessage: {
        addListener: fn => {
          listener = fn;
        },
      },
    },
    storage: {
      local: {
        get: async keys => {
          const ks = Array.isArray(keys) ? keys : [keys];
          return Object.fromEntries(ks.filter(k => storage.has(k)).map(k => [k, storage.get(k)]));
        },
        set: async obj => {
          for (const [k, v] of Object.entries(obj)) storage.set(k, structuredClone(v));
        },
      },
    },
  };
  const ctx = {
    URL,
    setTimeout,
    clearTimeout,
    Date,
    Math,
    chrome,
    claude: function claude() {},
    claude_duet: function claude_duet() {},
    gemini: function gemini() {},
    ai_studio: function ai_studio() {},
    chatgpt: function chatgpt() {},
    chatgpt_dots: function chatgpt_dots() {},
    chatgpt_codex: function chatgpt_codex() {},
    importScripts: (...files) => {
      for (const f of files) {
        if (f === "sync.js" || f === "accounts.js" || f === "notebooklm.js") {
          runInNewContext(src(f), ctx);
        }
      }
    },
  };
  runInNewContext(src("background.js"), ctx);
  const ask = msg => new Promise(resolve => listener(msg, {}, resolve));
  assert.equal((await ask({type:"start", selectedKeys:[]})).ok, false);
  assert.equal((await ask({type:"start", selectedKeys:["claude:missing"]})).ok, false);
  const request = { type: "start", selectedKeys: ["claude:acc-live"], concurrency: 4 };
  const [started, duplicate] = await Promise.all([ask(request), ask(request)]);
  assert.equal(duplicate.ok, false);
  assert.match(duplicate.error, /already running/);
  assert.equal(started.ok, true);
  assert.equal(started.state.running, true);
  // Simulate popup closed while worker runs, then reopened.
  await new Promise(r => setTimeout(r, 120));
  const status = await ask({ type: "status" });
  assert.equal(status.ok, true);
  assert.equal(status.state.running, false);
  assert.equal(status.state.doneAccounts, 1);
  assert.deepEqual(Object.keys(status.state.accounts), ["claude:acc-live"]);
  assert.equal(status.state.failedAccounts, 0);
  assert.equal(storage.get("nbSyncState").doneAccounts, 1);
  const cached = await ask({ type: "refresh", cached: true });
  assert.deepEqual(Array.from(cached.accounts, a => a.key).sort(), ["claude:acc-live", "gemini:acc-live"]);
});

test("cross-service interleaving starts Claude, Gemini, and ChatGPT concurrently in first wave", async () => {
  const { syncAccounts, interleaveByService } = loadAccounts();
  const syncBatch = loadSync();
  const accounts = new Map();
  for (const [svc, n] of [
    ["claude", 4],
    ["gemini", 4],
    ["chatgpt", 5],
  ]) {
    for (let i = 0; i < n; i++) {
      const acc = "acc-" + i;
      accounts.set(svc + ":" + acc, {
        provider: { key: svc, name: svc },
        account: acc,
        label: acc,
        tabs: [{ id: accounts.size + 1, provider: { key: svc } }],
      });
    }
  }
  const interleaved = interleaveByService([...accounts.entries()]);
  assert.deepEqual([...interleaved.slice(0, 3).map(([, e]) => e.provider.key)], ["claude", "gemini", "chatgpt"]);
  const startedOrder = [];
  const invoke = async (tab, op, key, id) => {
    if (op === "identify") return [...accounts.values()].find(a => a.tabs[0].id === tab.id)?.account;
    if (op === "memory") return { op: "memory", service: tab.provider.key, account: key };
    if (op === "list") return ["chat-1"];
    if (op === "read") {
      startedOrder.push(tab.provider.key);
      await new Promise(r => setTimeout(r, 15));
      return {
        version: 1,
        service: tab.provider.key,
        account: key,
        id,
        title: "T",
        sourceCount: 1,
        files: 0,
        messages: [{ id: "m1", role: "user", at: 1000, text: "hi" }],
      };
    }
    throw Error("unexpected op " + op);
  };
  const jobs = new Map();
  const send = async data => {
    const k = data.service + ":" + data.account;
    if (data.op === "sync-state") return { ok: true, ...(jobs.get(k) || { run: null }) };
    if (data.op === "sync-start") {
      const j = { run: 1, total: 1, done: 0, pending: ["chat-1"], prepared: false };
      jobs.set(k, j);
      return { ok: true, ...j };
    }
    if (data.op === "sync-ack") {
      jobs.get(k).done = 1;
      jobs.get(k).pending = [];
      return { ok: true };
    }
    if (data.op === "sync-finish") {
      jobs.get(k).prepared = true;
      return { ok: true, built: 1, documents: 1 };
    }
    return { ok: true, new: 1, changed: 0, skipped: 0 };
  };
  const res = await syncAccounts({ accounts, invoke, send, syncBatch, concurrency: 4 });
  assert.equal(res.results.filter(r => r.ok).length, 13);
  assert.equal(new Set(startedOrder.slice(0, 4)).size, 3);
});

test("background worker hydrates persisted state on refresh after restart and uses only cached NotebookLM capacity", async () => {
  let listener = null;
  const storage = new Map([
    [
      "nbSyncState",
      {
        running: true,
        mode: "sync",
        concurrency: 4,
        totalAccounts: 2,
        doneAccounts: 1,
        failedAccounts: 0,
        accounts: {
          "claude:a": { key: "claude:a", service: "claude", account: "a", status: "done", done: 3, total: 3 },
        },
        totals: { new: 3, changed: 0, skipped: 0, filesVerified: 0 },
        message: "1/2 done",
        updatedAt: 1,
      },
    ],
  ]);
  let googleAccess = false;
  const chrome = {
    tabs: {
      query: async ({ url }) => {
        if (JSON.stringify(url)?.includes("notebook.google.com")) googleAccess = true;
        return [];
      },
    },
    scripting: { executeScript: async () => { googleAccess = true; } },
    runtime: {
      sendNativeMessage: async () => ({ ok: true }),
      sendMessage: async () => {},
      onMessage: {
        addListener: fn => {
          listener = fn;
        },
      },
    },
    storage: {
      local: {
        get: async keys => {
          const ks = Array.isArray(keys) ? keys : [keys];
          return Object.fromEntries(ks.filter(k => storage.has(k)).map(k => [k, storage.get(k)]));
        },
        set: async obj => {
          for (const [k, v] of Object.entries(obj)) storage.set(k, structuredClone(v));
        },
      },
    },
  };
  const ctx = {
    URL,
    setTimeout,
    clearTimeout,
    Date,
    Math,
    chrome,
    claude: () => {},
    claude_duet: () => {},
    gemini: () => {},
    ai_studio: () => {},
    chatgpt: () => {},
    chatgpt_dots: () => {},
    chatgpt_codex: () => {},
    importScripts: (...files) => {
      for (const f of files) {
        if (f === "sync.js" || f === "accounts.js" || f === "notebooklm.js") runInNewContext(src(f), ctx);
      }
    },
  };
  runInNewContext(src("background.js"), ctx);
  const ask = msg => new Promise(resolve => listener(msg, {}, resolve));
  const ref = await ask({ type: "refresh" });
  assert.equal(ref.ok, true);
  assert.equal(ref.state.running, false);
  assert.equal(ref.state.doneAccounts, 1);
  assert.equal(ref.state.accounts["claude:a"].status, "done");
  const nblm = await ask({ type: "nblm-status" });
  assert.equal(nblm.ok, true);
  assert.equal(googleAccess, true); // Refresh inspected the NotebookLM tab host directly; capacity still comes only from the archive.
  // The test host has no publication record yet, so nothing is invented.
  assert.equal(nblm.noteCount, null);
  assert.equal(nblm.sourceCount, null);
  assert.equal(nblm.maxNotes, 500);
  assert.equal(nblm.maxSources, 50);
});

test("multi-adapter-per-host discovery isolates claude_duet, chatgpt_codex, and fail-closed chatgpt_dots", async () => {
  const { discoverAccounts, syncAccounts } = loadAccounts();
  const syncBatch = loadSync();
  const providers = {
    "claude.ai": [
      { name: "Claude", key: "claude" },
      { name: "Claude Duet", key: "claude_duet" },
    ],
    "chatgpt.com": [
      { name: "ChatGPT", key: "chatgpt" },
      { name: "ChatGPT Dots", key: "chatgpt_dots" },
      { name: "Codex Web", key: "chatgpt_codex" },
    ],
  };
  const tabs = [
    { id: 1, url: "https://claude.ai/c/1", cookieStoreId: "firefox-default" },
    { id: 2, url: "https://chatgpt.com/c/1", cookieStoreId: "firefox-container-1" },
    { id: 3, url: "https://chatgpt.com/c/2", cookieStoreId: "firefox-container-2" }, // signed out
  ];
  const memoryCalls = [];
  const invoke = async (tab, op, key, id) => {
    if (tab.id === 3) throw Error("signed out");
    const expectedId = tab.id === 1 ? "u1/o1" : "u2/a2";
    if (op === "account-info") return { id: expectedId, label: tab.id === 1 ? "c@test" : "g@test" };
    if (op === "identify") return expectedId;
    if (op === "memory") {
      memoryCalls.push(tab.provider.key);
      if (tab.provider.key === "chatgpt_dots") {
        const err = Error("ChatGPT Dots endpoint unavailable on this account (HTTP 404)");
        err.status = 404;
        throw err;
      }
      return { op: "memory", service: tab.provider.key, account: key };
    }
    if (op === "list") return ["item-1"];
    if (op === "read") {
      return {
        version: 1,
        service: tab.provider.key,
        account: key,
        id,
        title: "T",
        sourceCount: 1,
        files: 0,
        messages: [{ id: "m1", role: "user", at: 1000, text: "hi" }],
      };
    }
    throw Error("unexpected " + op);
  };
  const { accounts, unavailable } = await discoverAccounts(tabs, providers, invoke);
  assert.equal(accounts.size, 5);
  assert.equal(unavailable.length, 1); // signed-out tab counted once, not 3x
  const jobs = new Map();
  const send = async data => {
    const k = data.service + ":" + data.account;
    if (data.op === "sync-state") return { ok: true, ...(jobs.get(k) || { run: null }) };
    if (data.op === "sync-start") {
      const j = { run: 1, total: 1, done: 0, pending: ["item-1"], prepared: false };
      jobs.set(k, j);
      return { ok: true, ...j };
    }
    if (data.op === "sync-ack") {
      jobs.get(k).done = 1;
      jobs.get(k).pending = [];
      return { ok: true };
    }
    if (data.op === "sync-finish") {
      jobs.get(k).prepared = true;
      return { ok: true, built: 1, documents: 1 };
    }
    return { ok: true, new: 1, changed: 0, skipped: 0 };
  };
  const res = await syncAccounts({ accounts, invoke, send, syncBatch, concurrency: 4 });
  const okKeys = res.results
    .filter(r => r.ok)
    .map(r => r.key)
    .sort();
  const failKeys = res.results.filter(r => !r.ok);
  assert.deepEqual([...okKeys], ["chatgpt:u2/a2", "chatgpt_codex:u2/a2", "claude:u1/o1", "claude_duet:u1/o1"]);
  assert.equal(failKeys.length, 1);
  assert.equal(failKeys[0].key, "chatgpt_dots:u2/a2");
  assert.match(failKeys[0].error, /404/);
  assert.equal(memoryCalls.includes("claude_duet"), true);
  assert.equal(memoryCalls.includes("chatgpt_codex"), true);
  assert.equal(memoryCalls.includes("chatgpt_dots"), true);
});

test("manifest host permissions and background registry include all 7 services with fail-closed AI Studio capabilities", async () => {
  const manifest = JSON.parse(src("manifest.json"));
  // Only for reading the session cookie; sync never opens or scripts NotebookLM.
  assert.ok(manifest.host_permissions.includes("https://notebook.google.com/*"));
  for (const host of [
    "https://claude.ai/*",
    "https://gemini.google.com/*",
    "https://aistudio.google.com/*",
    "https://alkalimakersuite-pa.clients6.google.com/*",
    "https://chatgpt.com/*",
  ]) {
    assert.ok(manifest.host_permissions.includes(host), "missing host permission " + host);
  }
  let listener = null;
  const storage = new Map();
  const chrome = {
    tabs: {
      query: async () => [
        { id: 1, url: "https://claude.ai/c/1", cookieStoreId: "firefox-container-1" },
        { id: 2, url: "https://gemini.google.com/app", cookieStoreId: "firefox-container-1" },
        { id: 3, url: "https://aistudio.google.com/prompts/new_chat", cookieStoreId: "firefox-container-1" },
        { id: 4, url: "https://aistudio.google.com/prompts/abc", cookieStoreId: "firefox-container-2" },
        { id: 5, url: "https://chatgpt.com/c/1", cookieStoreId: "firefox-container-1" },
      ],
    },
    scripting: {
      executeScript: async ({ target: { tabId }, func, args: [op] }) => {
        assert.equal(op, "account-info");
        if (tabId === 1) return [{ result: { id: "u1/o1", label: "claude@test", hasContent } }];
        if (tabId === 2 || tabId === 3 || tabId === 4)
          return [{ result: { id: "123456789012345678901", label: "g@test" } }];
        if (tabId === 5) return [{ result: { id: "u2/a2", label: "oai@test", hasContent } }];
        return [{ result: null }];
      },
    },
    runtime: {
      sendNativeMessage: async () => ({ ok: true }),
      sendMessage: async () => {},
      onMessage: {
        addListener: fn => {
          listener = fn;
        },
      },
    },
    storage: {
      local: {
        get: async keys => {
          const ks = Array.isArray(keys) ? keys : [keys];
          return Object.fromEntries(ks.filter(k => storage.has(k)).map(k => [k, storage.get(k)]));
        },
        set: async obj => {
          for (const [k, v] of Object.entries(obj)) storage.set(k, structuredClone(v));
        },
      },
    },
  };
  let hasContent = false;
  const imported = [];
  const ctx = {
    URL,
    setTimeout,
    clearTimeout,
    Date,
    Math,
    chrome,
    claude: () => {},
    claude_duet: () => {},
    gemini: () => {},
    ai_studio: () => {},
    chatgpt: () => {},
    chatgpt_dots: () => {},
    chatgpt_codex: () => {},
    importScripts: (...files) => {
      imported.push(...files);
      for (const f of files) {
        if (f === "sync.js" || f === "accounts.js" || f === "notebooklm.js") runInNewContext(src(f), ctx);
      }
    },
  };
  runInNewContext(src("background.js"), ctx);
  assert.ok(imported.includes("ai_studio.js"));
  const ask = msg => new Promise(resolve => listener(msg, {}, resolve));
  const plain = await ask({ type: "refresh" });
  assert.deepEqual(Array.from(plain.accounts, a => a.service).sort(), ["ai_studio", "chatgpt", "claude", "gemini"]);
  assert.equal(plain.unavailable, 0);
  hasContent = true;
  const refDefault = await ask({ type: "refresh" });
  assert.equal(refDefault.ok, true);
  assert.deepEqual(
    Array.from(refDefault.accounts, a => a.key).sort(),
    [
      "ai_studio:123456789012345678901",
      "chatgpt:u2/a2",
      "chatgpt_codex:u2/a2",
      "chatgpt_dots:u2/a2",
      "claude:u1/o1",
      "claude_duet:u1/o1",
      "gemini:123456789012345678901",
    ],
  );
  const ref = await ask({ type: "refresh", includeExperimental: true });
  assert.equal(ref.ok, true);
  const keys = ref.accounts.map(a => a.key).sort();
  assert.deepEqual(
    [...keys],
    [
      "ai_studio:123456789012345678901",
      "chatgpt:u2/a2",
      "chatgpt_codex:u2/a2",
      "chatgpt_dots:u2/a2",
      "claude:u1/o1",
      "claude_duet:u1/o1",
      "gemini:123456789012345678901",
    ],
  );
  const aiEntry = ref.accounts.find(a => a.service === "ai_studio");
  assert.equal(aiEntry.tabCount, 2);
  assert.deepEqual([...aiEntry.containers].sort(), ["firefox-container-1", "firefox-container-2"]);
  assert.deepEqual({ ...aiEntry.capabilities }, { memory: false, files: false, fileBytes: false });
  const gemEntry = ref.accounts.find(a => a.service === "gemini");
  assert.equal(gemEntry.tabCount, 1);
  assert.deepEqual({ ...gemEntry.capabilities }, { memory: true, files: false, fileBytes: false });
});

test("capability gating fails closed for unverified memory and file bytes without touching tabs", async () => {
  const { boundInvoke, syncMemoryAccounts, getCapabilities } = loadAccounts();
  assert.deepEqual({ ...getCapabilities({ key: "ai_studio" }) }, { memory: false, files: false, fileBytes: false });
  assert.deepEqual(
    { ...getCapabilities({ key: "unknown_future_service" }) },
    { memory: false, files: false, fileBytes: false },
  );
  assert.deepEqual({ ...getCapabilities({ key: "gemini" }) }, { memory: true, files: false, fileBytes: false });

  let called = 0;
  const invoke = async (_tab, op, key) => {
    called++;
    if (op === "identify") return key;
    return { op, service: "claude", account: key };
  };
  const aiEntry = {
    provider: { key: "ai_studio", capabilities: { memory: false, files: false, fileBytes: false } },
    account: "123",
    tabs: [{ id: 1 }],
  };
  await assert.rejects(boundInvoke(aiEntry, invoke, "memory", "123"), /not verified/);
  await assert.rejects(boundInvoke(aiEntry, invoke, "file", "123", { id: "f1" }), /not verified/);
  await assert.rejects(
    boundInvoke(aiEntry, invoke, "file-chunk", "123", { transfer: "t1", offset: 0 }),
    /not verified/,
  );
  assert.equal(called, 0);

  const gemEntry = { provider: { key: "gemini" }, account: "123", tabs: [{ id: 2 }] };
  await assert.rejects(boundInvoke(gemEntry, invoke, "file", "123", { id: "f1" }), /not verified/);
  assert.equal(called, 0);

  const accounts = new Map([
    [
      "ai_studio:123",
      {
        provider: { key: "ai_studio" },
        account: "123",
        label: "g@test",
        tabs: [{ id: 1, provider: { key: "ai_studio" } }],
      },
    ],
    [
      "claude:a1",
      { provider: { key: "claude" }, account: "a1", label: "c@test", tabs: [{ id: 2, provider: { key: "claude" } }] },
    ],
  ]);
  const stateUpdates = [];
  const memCalls = [];
  const res = await syncMemoryAccounts({
    accounts,
    invoke: async (tab, op, key) => {
      memCalls.push([tab.provider.key, op]);
      if (op === "identify") return tab.id === 1 ? "123" : "a1";
      return { op: "memory", service: tab.provider.key, account: key };
    },
    send: async () => ({ ok: true, revisions: 1, parts: 2 }),
    concurrency: 2,
    onAccountState: (k, st) => stateUpdates.push([k, st.status]),
  });
  const aiRes = res.find(r => r.key === "ai_studio:123");
  const clRes = res.find(r => r.key === "claude:a1");
  assert.equal(aiRes.ok, false);
  assert.equal(aiRes.unsupported, true);
  assert.equal(clRes.ok, true);
  assert.ok(!memCalls.some(([svc]) => svc === "ai_studio"));
  assert.ok(stateUpdates.some(([k, st]) => k === "ai_studio:123" && st === "unsupported"));
});

test("metadata-only attachments are counted separately and malformed data is never acknowledged", async () => {
  const sync = loadSync();
  for (const [service, status] of [["gemini", "blocked_cors_reencoded"], ["ai_studio", "blocked_drive_auth"]]) {
    const seen = [];
    const fileMeta = [{ status }, { status }];
    const args = {
      service, account: "a",
      invoke: async () => ({
        service, account: "a", id: "c", files: 0, sourceCount: 1,
        messages: [{ hasFile: true, fileMeta }],
      }),
      send: async ({ op }) => {
        seen.push(op);
        return { ok: true, total: 1, done: 0, run: 1, pending: ["c"], new: 1, changed: 0, skipped: 0 };
      },
    };
    const result = await sync(args);
    assert.equal(result.filesVerified, 0);
    assert.equal(result.filesPending, 2);
    assert.ok(seen.includes("sync-ack"));
    seen.length = 0;
    fileMeta[0].status = "unknown";
    await assert.rejects(sync(args), /Unknown attachment metadata/);
    assert.deepEqual(seen, ["sync-state"]);
  }
});
