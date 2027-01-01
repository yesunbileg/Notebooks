import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import test from "node:test";

const source = readFileSync(new URL("../extension/notebooklm.js", import.meta.url), "utf8");
const api = runInNewContext(source + "\n;({ notebookLmPageIdentity, discoverNotebookLmAccounts, captureNotebookLmSession })", { URL });
const ACCOUNT = "112500568870931607709";

test("NotebookLM page identity is standalone when injected into MAIN world", () => {
  // chrome.scripting.executeScript serializes only the function body.
  const injected = "(" + api.notebookLmPageIdentity.toString() + ")()";
  assert.equal(
    runInNewContext(injected, {
      window: { WIZ_global_data: { S06Grb: ACCOUNT, W3Yyqf: ACCOUNT } },
    }),
    ACCOUNT,
  );
  assert.throws(
    () => runInNewContext(injected, {
      window: { WIZ_global_data: { S06Grb: ACCOUNT, W3Yyqf: "000000000000000000000" } },
    }),
    /identity is unavailable or unverified/,
  );
});

test("NotebookLM discovery is independent and separates Incognito from regular tabs", async () => {
  const tabs = [
    { id: 1, url: "https://notebook.google.com/notebook/a", cookieStoreId: "regular-store", incognito: false, active: false },
    { id: 2, url: "https://notebook.google.com/notebook/b", cookieStoreId: "regular-store", incognito: false, active: true },
    { id: 3, url: "https://notebook.google.com/notebook/c", cookieStoreId: "incognito-store", incognito: true, active: true },
    { id: 6, url: "https://notebook.google.com/notebook/bc6149e8-403f-45c0-a4a0-ab01498670b0", title: "Temporary container notebook", cookieStoreId: "incognito-store", incognito: true, active: true },
    { id: 4, url: "https://gemini.google.com/app", incognito: true },
    { id: 5, url: "https://notebook.google.com/notebook/d", cookieStoreId: "broken-store", incognito: true },
  ];
  const { accounts, unavailable } = await api.discoverNotebookLmAccounts(tabs, async tab => {
    if (tab.id === 5) throw Error("Signed out");
    return ACCOUNT;
  });
  assert.equal(accounts.size, 4);
  assert.equal(unavailable.length, 1);
  const regularOne = accounts.get("notebooklm:" + ACCOUNT + ":regular-store:tab:1");
  const regularTwo = accounts.get("notebooklm:" + ACCOUNT + ":regular-store:tab:2");
  const incognito = accounts.get("notebooklm:" + ACCOUNT + ":incognito-store:tab:3");
  const temporary = accounts.get("notebooklm:" + ACCOUNT + ":incognito-store:tab:6");
  assert.equal(temporary.notebookId, "bc6149e8-403f-45c0-a4a0-ab01498670b0");
  assert.match(temporary.label, /bc6149e8.*Incognito.*tab 6/);
  assert.equal(regularOne.tabs[0].id, 1);
  assert.equal(regularTwo.tabs[0].id, 2);
  assert.equal(incognito.tabs[0].id, 3);
  assert.match(incognito.label, /Incognito/);
  assert.match(regularOne.label, /Brave/);

});

test("session capture uses the selected NotebookLM Incognito cookie store only", async () => {
  const key = "notebooklm:" + ACCOUNT + ":incognito-store:tab:8";
  const accounts = new Map([[key, {
    account: ACCOUNT,
    incognito: true,
    tabId: 8,
    notebookId: "bc6149e8-403f-45c0-a4a0-ab01498670b0",
    tabTitle: "Temporary container notebook",
    tabs: [{ id: 8, url: "https://notebook.google.com/notebook/bc6149e8-403f-45c0-a4a0-ab01498670b0", cookieStoreId: "incognito-store", incognito: true }],
  }]]);
  const cookieCalls = [];
  const storesCalls = [];
  const stored = [];
  const result = await api.captureNotebookLmSession({
    selected: key,
    accounts,
    readIdentity: async tab => {
      assert.equal(tab.id, 8);
      return ACCOUNT;
    },
    getCookieStores: async () => {
      storesCalls.push(true);
      return [];
    },
    getCookies: async options => {
      cookieCalls.push(options);
      return [
        { name: "SID", value: "incognito-sid", domain: ".google.com" },
        { name: "SID", value: "host-sid", domain: "notebook.google.com" },
        { name: "__Secure-1PSID", value: "secure-sid", domain: ".google.com" },
      ];
    },
    storeSession: async payload => {
      stored.push(payload);
      return { ok: true };
    },
  });
  assert.equal(cookieCalls.length, 1);
  assert.equal(cookieCalls[0].url, "https://notebook.google.com/");
  assert.equal(cookieCalls[0].storeId, "incognito-store");
  assert.equal(storesCalls.length, 0);
  assert.equal(stored.length, 1);
  assert.equal(stored[0].account, ACCOUNT);
  assert.match(stored[0].cookies, /SID=host-sid/);
  assert.doesNotMatch(stored[0].cookies, /SID=incognito-sid/);
  assert.equal(result.service, "notebooklm");
  assert.equal(result.incognito, true);
  assert.equal(result.cookieCount, 2);
  assert.equal(result.tabId, 8);
  assert.equal(result.notebookId, "bc6149e8-403f-45c0-a4a0-ab01498670b0");
  assert.equal(result.tabTitle, "Temporary container notebook");
});

test("Incognito capture refuses to fall back to the regular cookie store", async () => {
  const key = "notebooklm:" + ACCOUNT + ":incognito:tab:9";
  let stored = false;
  await assert.rejects(api.captureNotebookLmSession({
    selected: key,
    accounts: new Map([[key, {
      account: ACCOUNT,
      incognito: true,
      tabId: 9,
      tabs: [{ id: 9, incognito: true }],
    }]]),
    readIdentity: async () => ACCOUNT,
    getCookieStores: async () => [],
    getCookies: async () => {
      throw Error("must not query the default store");
    },
    storeSession: async () => {
      stored = true;
      return { ok: true };
    },
  }), /refusing to use regular cookies/);
  assert.equal(stored, false);
});

test("session capture fails closed on account switches, missing auth cookies, and failed keyring stores", async () => {
  const key = "notebooklm:" + ACCOUNT + ":regular-store:tab:10";
  const accounts = new Map([[key, {
    account: ACCOUNT,
    incognito: false,
    tabId: 10,
    tabs: [{ id: 10, cookieStoreId: "regular-store" }],
  }]]);
  const base = {
    selected: key,
    accounts,
    readIdentity: async () => "999999999999999999999",
    getCookieStores: async () => [],
    getCookies: async () => [{ name: "SID", value: "sid", domain: ".google.com" }],
    storeSession: async () => ({ ok: true }),
  };
  await assert.rejects(api.captureNotebookLmSession(base), /changed Google accounts/);
  await assert.rejects(api.captureNotebookLmSession({
    ...base,
    readIdentity: async () => ACCOUNT,
    getCookies: async () => [{ name: "NID", value: "not-auth", domain: ".google.com" }],
  }), /no active Google authentication/);
  await assert.rejects(api.captureNotebookLmSession({
    ...base,
    readIdentity: async () => ACCOUNT,
    storeSession: async () => ({ ok: false, error: "native failure" }),
  }), /native failure/);
});
