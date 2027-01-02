// Per-account request budgets, and the lists that let a sync skip what did not change.
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import test from "node:test";

const src = name => readFileSync(new URL("../extension/" + name, import.meta.url), "utf8");
const accounts = () =>
  runInNewContext(src("accounts.js") + "\n;({syncAccounts,createServiceLimiter})", {
    URL, setTimeout, clearTimeout, Date, Math,
  });

const peak = async (limiter, jobs) => {
  let now = 0, max = 0;
  await Promise.all(Array.from({ length: jobs }, () => limiter.run(async () => {
    max = Math.max(max, ++now);
    await new Promise(r => setTimeout(r, 5));
    now--;
  }, "read")));
  return max;
};

test("ChatGPT, Claude and Gemini send six requests at once, half after a 429", async () => {
  const { createServiceLimiter } = accounts();
  for (const service of ["chatgpt", "claude", "gemini"]) {
    const limiter = createServiceLimiter(service, { baseBackoffMs: 1 });
    assert.equal(await peak(limiter, 20), 6);
    let limited = true;
    await limiter.run(async () => {
      if (!limited) return;
      limited = false;
      throw Object.assign(Error("HTTP 429"), { status: 429 });
    }, "read");
    assert.equal(await peak(limiter, 20), 3);
  }
});

test("two accounts of one site have separate budgets", async () => {
  const { syncAccounts } = accounts();
  const entries = new Map(["a", "b"].map((account, i) => [
    "claude:" + account,
    { provider: { key: "claude" }, account, tabs: [{ id: i }] },
  ]));
  let now = 0, max = 0;
  const syncBatch = async ({ rateLimit }) => {
    await rateLimit(async () => {
      max = Math.max(max, ++now);
      await new Promise(r => setTimeout(r, 10));
      now--;
    }, "read");
    return { prepared: true, seconds: { chats: 0.5 } };
  };
  const result = await syncAccounts({
    accounts: entries, syncBatch, invoke: async () => {}, send: async () => {},
    serviceLimits: { claude: { maxConcurrent: 1 } },
  });
  assert.equal(max, 2);
  assert.equal(result.results[0].steps.chats, 0.5);
});

const chatgptList = async known => {
  const requests = [];
  // 250 chats, newest first; the adapter pages by 100.
  const all = Array.from({ length: 250 }, (_, i) => ({ id: "c" + i, title: "t", update_time: new Date(2e12 - i * 1000).toISOString() }));
  const fetch = async input => {
    const url = new URL(String(input), "https://chatgpt.com");
    let body;
    if (url.pathname === "/api/auth/session") body = { accessToken: "x", account: { id: "acct" }, user: { id: "u" } };
    else if (url.pathname.includes("accounts/check")) body = { accounts: { a: { account: { account_id: "acct", is_deactivated: false } } } };
    else if (url.pathname.includes("sidebar")) body = { items: [], cursor: null };
    else if (url.searchParams.get("is_starred") === "true") {
      body = { offset: 0, total: 1, items: [{ id: "pinned", title: "p", update_time: all[0].update_time }] };
    } else {
      const offset = Number(url.searchParams.get("offset"));
      const archived = url.searchParams.get("is_archived") === "true";
      if (!archived) requests.push(offset);
      body = archived ? { offset, total: 0, items: [] } : { offset, total: all.length, items: all.slice(offset, offset + 100) };
    }
    return { ok: true, status: 200, headers: { get: () => "application/json" }, json: async () => body };
  };
  const chatgpt = runInNewContext("(" + src("chatgpt.js") + ")", {
    fetch, window: {}, location: { origin: "https://chatgpt.com" }, URL, setTimeout, clearTimeout, Date, Math, AbortSignal,
  });
  const listed = await chatgpt("list", "acct", known(all), false);
  return { requests, listed };
};

test("the ChatGPT list stops at the first unchanged page and keeps the rest", async () => {
  const known = all => all.map(c => ({ id: c.id, title: c.title, revision: c.update_time, done: true }));
  const full = await chatgptList(() => null);
  assert.deepEqual(full.requests, [0, 100, 200]);
  const short = await chatgptList(known);
  assert.deepEqual(short.requests, [0]);
  assert.equal(short.listed.length, 251);
  assert.ok(short.listed.some(c => c.id === "pinned"), "a pinned chat is listed");
  assert.deepEqual(
    JSON.parse(JSON.stringify(short.listed.map(c => c.id).sort())),
    JSON.parse(JSON.stringify(full.listed.map(c => c.id).sort())),
  );
  // One chat on the first page is not imported yet: keep going to the next page.
  const pending = await chatgptList(all => known(all).map((k, i) => (i === 5 ? { ...k, done: false } : k)));
  assert.deepEqual(pending.requests, [0, 100]);
});
