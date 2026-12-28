// Durable MV3 background service worker for bounded parallel multi-account sync.
// Runs independently of the popup so closing/reopening the popup never interrupts sync.
importScripts("claude.js", "claude_duet.js", "gemini.js", "ai_studio.js", "chatgpt.js", "chatgpt_dots.js", "chatgpt_codex.js", "sync.js", "accounts.js");

const PROVIDERS = {
 "claude.ai": [
  { name: "Claude", key: "claude", func: claude, capabilities: { memory: true, files: true, fileBytes: true } },
  { name: "Claude Duet", key: "claude_duet", func: claude_duet, capabilities: { memory: true, files: true, fileBytes: true } },
 ],
 "gemini.google.com": [
  { name: "Gemini", key: "gemini", func: gemini, capabilities: { memory: true, files: false, fileBytes: false } },
 ],
 "aistudio.google.com": [
  { name: "AI Studio", key: "ai_studio", func: ai_studio, capabilities: { memory: false, files: false, fileBytes: false } },
 ],
 "chatgpt.com": [
  { name: "ChatGPT", key: "chatgpt", func: chatgpt, capabilities: { memory: true, files: true, fileBytes: true } },
  { name: "ChatGPT Dots", key: "chatgpt_dots", func: chatgpt_dots, capabilities: { memory: true, files: false, fileBytes: false } },
  { name: "Codex Web", key: "chatgpt_codex", func: chatgpt_codex, capabilities: { memory: true, files: false, fileBytes: false } },
 ],
};

const STATE_KEY = "nbSyncState";
const CONCURRENCY_KEY = "nbConcurrency";
const NBLM_MAX_SOURCES = 50;
const NBLM_RESERVED_SLOTS = 2;

let runningPromise = null;
let currentState = {
 running: false, mode: null, concurrency: DEFAULT_CONCURRENCY,
 totalAccounts: 0, doneAccounts: 0, failedAccounts: 0, skippedAccounts: 0, unavailableTabs: 0,
 accounts: {}, totals: { new: 0, changed: 0, skipped: 0, filesVerified: 0 },
 message: "", updatedAt: 0,
};

async function invokeTab(tab, op, key = null, id = null) {
 const [res] = await chrome.scripting.executeScript({
  target: { tabId: tab.id }, world: "MAIN", func: tab.provider.func, args: [op, key, id],
 });
 if (res?.result == null) throw Error("Unexpected response");
 return res.result;
}
const sendNative = data => chrome.runtime.sendNativeMessage("org.yesko.notebooks", data);

let saveTimer = null, dirty = false;
function broadcast(state) {
 try { chrome.runtime.sendMessage({ type: "nb-state", state }).catch(() => {}); } catch {}
}
async function flushState() {
 saveTimer = null; dirty = false; currentState.updatedAt = Date.now();
 try { await chrome.storage.local.set({ [STATE_KEY]: currentState }); } catch {}
 broadcast(currentState);
}
function scheduleSave(immediate = false) {
 dirty = true;
 if (immediate) {
  if (saveTimer) { clearTimeout(saveTimer); saveTimer = null; }
  return flushState();
 }
 if (!saveTimer) saveTimer = setTimeout(() => { if (dirty) flushState(); }, 150);
}
function serializeDiscovered(accounts) {
 const list = [];
 for (const [key, entry] of accounts) {
  list.push({
   key,
   service: entry.provider.key,
   providerName: entry.provider.name,
   account: entry.account,
   label: entry.label || "",
   icon: entry.icon || "",
   tabCount: entry.tabs.length,
   containers: entry.containers || [],
   capabilities: entry.capabilities || getCapabilities(entry.provider),
  });
 }
 return list;
}
async function getSavedConcurrency() {
 try {
  const s = await chrome.storage.local.get(CONCURRENCY_KEY);
  return clampConcurrency(s[CONCURRENCY_KEY], DEFAULT_CONCURRENCY);
 } catch { return DEFAULT_CONCURRENCY; }
}
async function refreshDiscovery() {
 const tabs = await chrome.tabs.query({ url: Object.keys(PROVIDERS).map(h => "https://" + h + "/*") });
 return discoverAccounts(tabs, PROVIDERS, invokeTab);
}
async function hydrateState() {
 if (!currentState.running && !Object.keys(currentState.accounts || {}).length) {
  try {
   const stored = await chrome.storage.local.get(STATE_KEY);
   if (stored[STATE_KEY]) currentState = { ...currentState, ...stored[STATE_KEY], running: false };
  } catch {}
 }
 currentState.concurrency = await getSavedConcurrency();
 return currentState;
}
async function readNotebookLmCapacity(maxSources, reservedSlots) {
 const d = window.WIZ_global_data;
 if (!d || !d.S06Grb || !d.SNlM0e) return { ok: false, error: "Not signed in to NotebookLM" };
 const m = location.pathname.match(/^\/notebook\/([0-9a-f-]{12,})/i);
 const method = m ? "rLM1Ne" : "wXbhsf";
 const sourcePath = m ? "/notebook/" + m[1] : "/";
 const args = m ? [m[1], null, [2], null, 0] : [null, 1, null, [2]];
 const url = new URL("/_/LabsTailwindUi/data/batchexecute", location.origin);
 url.search = new URLSearchParams({
  rpcids: method,
  "source-path": sourcePath,
  rt: "c",
  _reqid: String(Math.floor(100000 + Math.random() * 900000)),
  bl: d.cfb2h,
  "f.sid": d.FdrFJe,
 });
 const r = await fetch(url, {
  method: "POST",
  redirect: "error",
  headers: { "X-Same-Domain": "1" },
  body: new URLSearchParams({
   at: d.SNlM0e,
   "f.req": JSON.stringify([[[method, JSON.stringify(args), null, "generic"]]]),
  }),
 });
 if (!r.ok) return { ok: false, error: "NotebookLM HTTP " + r.status };
 const txt = await r.text();
 let payload = null;
 for (const l of txt.split("\n")) {
  if (!l.startsWith("[[")) continue;
  const entry = JSON.parse(l).find(x => x[0] === "wrb.fr" && x[1] === method);
  if (entry && typeof entry[2] === "string") { payload = JSON.parse(entry[2]); break; }
 }
 if (!payload) return { ok: false, error: "Missing NotebookLM payload" };
 if (m) {
  const nb = payload?.[0];
  const sources = Array.isArray(nb?.[1]) ? nb[1] : [];
  return {
   ok: true,
   notebookId: m[1],
   title: typeof nb?.[0] === "string" ? nb[0] : "",
   sourceCount: sources.length,
   maxSources,
   reservedSlots,
   freeSlots: Math.max(0, maxSources - sources.length),
   usableSlots: Math.max(0, maxSources - reservedSlots - sources.length),
  };
 }
 const items = Array.isArray(payload?.[0]) ? payload[0] : [];
 if (!items.length) {
  return { ok: true, notebookId: null, title: "", sourceCount: 0, maxSources, reservedSlots, freeSlots: maxSources, usableSlots: Math.max(0, maxSources - reservedSlots), notebookCount: 0 };
 }
 const first = items[0];
 const sources = Array.isArray(first?.[1]) ? first[1] : [];
 return {
  ok: true,
  notebookId: typeof first?.[2] === "string" ? first[2] : null,
  title: typeof first?.[0] === "string" ? first[0] : "",
  sourceCount: sources.length,
  maxSources,
  reservedSlots,
  freeSlots: Math.max(0, maxSources - sources.length),
  usableSlots: Math.max(0, maxSources - reservedSlots - sources.length),
  notebookCount: items.length,
 };
}
async function fetchNotebookLmStatus() {
 try {
  const tabs = await chrome.tabs.query({ url: ["https://notebook.google.com/*"] });
  for (const t of tabs) {
   if (!Number.isInteger(t.id)) continue;
   try {
    const [res] = await chrome.scripting.executeScript({
     target: { tabId: t.id }, world: "MAIN", func: readNotebookLmCapacity, args: [NBLM_MAX_SOURCES, NBLM_RESERVED_SLOTS],
    });
    if (res?.result?.ok === true) {
     const info = { ...res.result, updatedAt: Date.now() };
     await chrome.storage.local.set({
      nblmSourceCount: info.sourceCount,
      nblmMaxSources: info.maxSources,
      nblmReservedSlots: info.reservedSlots,
      nblmUsableSlots: info.usableSlots,
      nblmTitle: info.title,
      nblmUpdatedAt: info.updatedAt,
     });
     return { ok: true, live: true, ...info };
    }
   } catch {}
  }
 } catch {}
 const s = await chrome.storage.local.get(["nblmSourceCount", "nblmMaxSources", "nblmReservedSlots", "nblmUsableSlots", "nblmTitle", "nblmUpdatedAt"]);
 if (Number.isInteger(s.nblmSourceCount)) {
  const maxSources = Number.isInteger(s.nblmMaxSources) ? s.nblmMaxSources : NBLM_MAX_SOURCES;
  const reservedSlots = Number.isInteger(s.nblmReservedSlots) ? s.nblmReservedSlots : NBLM_RESERVED_SLOTS;
  return {
   ok: true, live: false,
   title: s.nblmTitle || "",
   sourceCount: s.nblmSourceCount,
   maxSources, reservedSlots,
   freeSlots: Math.max(0, maxSources - s.nblmSourceCount),
   usableSlots: Number.isInteger(s.nblmUsableSlots) ? s.nblmUsableSlots : Math.max(0, maxSources - reservedSlots - s.nblmSourceCount),
   updatedAt: s.nblmUpdatedAt || 0,
  };
 }
 return { ok: true, live: false, sourceCount: null, maxSources: NBLM_MAX_SOURCES, reservedSlots: NBLM_RESERVED_SLOTS };
}
function recomputeCounts() {
 const vals = Object.values(currentState.accounts);
 currentState.doneAccounts = vals.filter(a => a.status === "done").length;
 currentState.skippedAccounts = vals.filter(a => a.status === "unsupported").length;
 currentState.failedAccounts = vals.filter(a => a.status === "error" || a.status === "cancelled").length;
}
async function runBackgroundJob({ mode, selected = "", concurrency }) {
 if (runningPromise) throw Error("Sync already running");
 const effectiveConcurrency = clampConcurrency(concurrency ?? (await getSavedConcurrency()));
 await chrome.storage.local.set({ [CONCURRENCY_KEY]: effectiveConcurrency });
 const { accounts, unavailable } = await refreshDiscovery();
 if (selected && !accounts.has(selected)) throw Error("Selected account unavailable");
 if (!accounts.size) throw Error("No accounts available");
 const targetCount = selected ? 1 : accounts.size;
 currentState = {
  running: true, mode, concurrency: effectiveConcurrency,
  totalAccounts: targetCount, doneAccounts: 0, failedAccounts: 0, skippedAccounts: 0, unavailableTabs: unavailable.length,
  accounts: {}, totals: { new: 0, changed: 0, skipped: 0, filesVerified: 0 },
  message: (mode === "memory" ? "Memory sync" : mode === "resume" ? "Resuming" : "Syncing") + " " + targetCount + " accounts (concurrency " + effectiveConcurrency + ")…",
  updatedAt: Date.now(),
 };
 await scheduleSave(true);
 const onAccountState = (key, st) => {
  currentState.accounts[key] = { ...(currentState.accounts[key] || {}), ...st };
  recomputeCounts();
  scheduleSave(false);
 };
 runningPromise = (async () => {
  try {
   if (mode === "memory") {
    const results = await syncMemoryAccounts({ accounts, selected, invoke: invokeTab, send: sendNative, concurrency: effectiveConcurrency, onAccountState });
    const ok = results.filter(r => r.ok);
    const rev = ok.reduce((n, r) => n + (r.revisions || 0), 0);
    const parts = ok.length ? Math.max(...ok.map(r => r.parts || 0)) : 0;
    const skipped = results.filter(r => r.unsupported);
    const failed = results.filter(r => !r.ok && !r.unsupported);
    currentState.message = "Memory · " + ok.length + "/" + results.length + " accounts synced\nRevisions +" + rev + " · NB Memory parts " + parts + (skipped.length ? "\nUnsupported: " + skipped.length : "") + (failed.length ? "\nFailed: " + failed.length : "");
   } else {
    const { results, totals } = await syncAccounts({
     accounts, selected, resume: mode === "resume", invoke: invokeTab, send: sendNative, syncBatch,
     concurrency: effectiveConcurrency, onAccountState,
     progress: (_entry, _r, t) => { currentState.totals = { ...t }; scheduleSave(false); },
    });
    currentState.totals = { ...totals };
    const failed = results.filter(r => !r.ok);
    currentState.message = (results.length - failed.length) + "/" + results.length + " accounts locally prepared\n" +
     Object.entries(totals).map(([k, v]) => k + " " + v).join(" · ") +
     (failed.length ? "\nFailed: " + failed.length + " (Resume continues pending accounts.)" : "") +
     (unavailable.length ? "\n" + unavailable.length + " unavailable tabs (not synced)." : "");
   }
  } catch (err) {
   currentState.message = "Stopped · " + (err?.message || "unexpected error");
  } finally {
   currentState.running = false;
   recomputeCounts();
   runningPromise = null;
   await scheduleSave(true);
  }
 })();
 return { ok: true, started: true, state: currentState };
}

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
 (async () => {
  if (!msg || typeof msg.type !== "string") { sendResponse({ ok: false, error: "Invalid message" }); return; }
  if (msg.type === "status") {
   await hydrateState();
   sendResponse({ ok: true, state: currentState });
   return;
  }
  if (msg.type === "refresh") {
   await hydrateState();
   const { accounts, unavailable } = await refreshDiscovery();
   sendResponse({ ok: true, accounts: serializeDiscovered(accounts), unavailable: unavailable.length, concurrency: currentState.concurrency, state: currentState });
   return;
  }
  if (msg.type === "nblm-status") {
   sendResponse(await fetchNotebookLmStatus());
   return;
  }
  if (msg.type === "set-concurrency") {
   const c = clampConcurrency(msg.concurrency, DEFAULT_CONCURRENCY);
   await chrome.storage.local.set({ [CONCURRENCY_KEY]: c });
   currentState.concurrency = c;
   broadcast(currentState);
   sendResponse({ ok: true, concurrency: c });
   return;
  }
  if (msg.type === "start" || msg.type === "resume" || msg.type === "memory") {
   const mode = msg.type === "start" ? "sync" : msg.type;
   sendResponse(await runBackgroundJob({ mode, selected: typeof msg.selected === "string" ? msg.selected : "", concurrency: msg.concurrency }));
   return;
  }
  sendResponse({ ok: false, error: "Unknown command" });
 })().catch(err => sendResponse({ ok: false, error: err?.message || "Background error" }));
 return true;
});
