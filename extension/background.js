// Durable MV3 background service worker for bounded parallel multi-account sync.
// Runs independently of the popup so closing/reopening the popup never interrupts sync.
importScripts(
  "claude.js",
  "claude_duet.js",
  "gemini.js",
  "ai_studio.js",
  "chatgpt.js",
  "chatgpt_dots.js",
  "chatgpt_codex.js",
  "sync.js",
  "accounts.js",
);

const PROVIDERS = {
  "claude.ai": [
    { name: "Claude", key: "claude", func: claude, capabilities: { memory: true, files: true, fileBytes: true } },
    {
      name: "Claude Duet",
      key: "claude_duet",
      func: claude_duet,
      capabilities: { memory: true, files: true, fileBytes: true },
    },
  ],
  "gemini.google.com": [
    { name: "Gemini", key: "gemini", func: gemini, capabilities: { memory: true, files: false, fileBytes: false } },
  ],
  "aistudio.google.com": [
    {
      name: "AI Studio",
      key: "ai_studio",
      func: ai_studio,
      capabilities: { memory: false, files: false, fileBytes: false },
    },
  ],
  "chatgpt.com": [
    { name: "ChatGPT", key: "chatgpt", func: chatgpt, capabilities: { memory: true, files: true, fileBytes: true } },
    {
      name: "ChatGPT Dots",
      key: "chatgpt_dots",
      func: chatgpt_dots,
      experimental: true,
      capabilities: { memory: true, files: false, fileBytes: false },
    },
    {
      name: "Codex Web",
      key: "chatgpt_codex",
      func: chatgpt_codex,
      capabilities: { memory: true, files: false, fileBytes: false },
    },
  ],
};

const STATE_KEY = "nbSyncState";
const CONCURRENCY_KEY = "nbConcurrency";
const NBLM_MAX_SOURCES = 50;
const NBLM_RESERVED_SLOTS = 2;

let runningPromise = null;
let currentState = {
  running: false,
  mode: null,
  concurrency: DEFAULT_CONCURRENCY,
  totalAccounts: 0,
  doneAccounts: 0,
  failedAccounts: 0,
  skippedAccounts: 0,
  unavailableTabs: 0,
  accounts: {},
  totals: { new: 0, changed: 0, skipped: 0, filesVerified: 0 },
  message: "",
  updatedAt: 0,
};

async function invokeTab(tab, op, key = null, id = null) {
  const [res] = await chrome.scripting.executeScript({
    target: { tabId: tab.id },
    world: "MAIN",
    func: tab.provider.func,
    args: [op, key, id],
  });
  if (res?.result == null) throw Error("Unexpected response");
  return res.result;
}
// Persistent queued native-messaging port (reuses one Rust process across frames).
const NATIVE_HOST = "org.yesko.notebooks";
const KEEPALIVE_ALARM = "nb-sync-keepalive";
let nativePort = null;
let nativeQueue = [];
let nativeInFlight = null;

function drainNativeQueue() {
  if (nativeInFlight || !nativeQueue.length) return;
  if (!nativePort) {
    try {
      nativePort = chrome.runtime.connectNative(NATIVE_HOST);
      const port = nativePort;
      port.onMessage.addListener(msg => {
        if (port !== nativePort) return;
        const current = nativeInFlight;
        nativeInFlight = null;
        if (current) current.resolve(msg);
        drainNativeQueue();
      });
      port.onDisconnect.addListener(() => {
        if (port !== nativePort) return;
        const errMsg = chrome.runtime.lastError?.message || "Native host disconnected";
        nativePort = null;
        const current = nativeInFlight;
        nativeInFlight = null;
        if (current) current.reject(Error(errMsg));
        while (nativeQueue.length) nativeQueue.shift().reject(Error(errMsg));
      });
    } catch (err) {
      nativePort = null;
      while (nativeQueue.length) nativeQueue.shift().reject(err);
      return;
    }
  }
  nativeInFlight = nativeQueue.shift();
  try {
    nativePort.postMessage(nativeInFlight.data);
  } catch (err) {
    const failed = nativeInFlight;
    nativeInFlight = null;
    failed.reject(err);
    try {
      nativePort.disconnect();
    } catch {}
    nativePort = null;
    drainNativeQueue();
  }
}

const sendNative = data => {
  if (typeof chrome.runtime.connectNative !== "function") {
    return chrome.runtime.sendNativeMessage(NATIVE_HOST, data);
  }
  return new Promise((resolve, reject) => {
    nativeQueue.push({ data, resolve, reject });
    drainNativeQueue();
  });
};

function closeNativeWhenIdle() {
  if (nativePort && !nativeInFlight && !nativeQueue.length) {
    try {
      nativePort.disconnect();
    } catch {}
    nativePort = null;
  }
}

chrome.alarms?.onAlarm?.addListener(alarm => {
  if (alarm?.name === KEEPALIVE_ALARM && runningPromise) {
    // Periodic alarm callback keeps MV3 service worker alive while a manual sync runs.
    scheduleSave(false);
  }
});

let saveTimer = null,
  dirty = false;
function broadcast(state) {
  try {
    chrome.runtime.sendMessage({ type: "nb-state", state }).catch(() => {});
  } catch {}
}
async function flushState() {
  saveTimer = null;
  dirty = false;
  currentState.updatedAt = Date.now();
  try {
    await chrome.storage.local.set({ [STATE_KEY]: currentState });
  } catch {}
  broadcast(currentState);
}
function scheduleSave(immediate = false) {
  dirty = true;
  if (immediate) {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
    return flushState();
  }
  if (!saveTimer)
    saveTimer = setTimeout(() => {
      if (dirty) flushState();
    }, 150);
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
  } catch {
    return DEFAULT_CONCURRENCY;
  }
}
async function refreshDiscovery(includeExperimental = false) {
  const tabs = await chrome.tabs.query({ url: Object.keys(PROVIDERS).map(h => "https://" + h + "/*") });
  return discoverAccounts(tabs, PROVIDERS, invokeTab, { includeExperimental });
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
async function readNotebookLmCapacity(maxSources, reservedSlots, preferredNotebookId = null) {
  const d = window.WIZ_global_data;
  if (!d || !d.S06Grb || !d.SNlM0e) return { ok: false, error: "Not signed in to NotebookLM" };
  const acctPrefix = location.pathname.match(/^\/u\/\d+\//)?.[0] || "/";
  const m = location.pathname.match(/^\/(?:u\/\d+\/)?notebook\/([0-9a-f-]{12,})/i);
  const method = m ? "rLM1Ne" : "wXbhsf";
  const sourcePath = m ? "/notebook/" + m[1] : "/";
  const args = m ? [m[1], null, [2], null, 0] : [null, 1, null, [2]];
  const url = new URL(acctPrefix + "_/LabsTailwindUi/data/batchexecute", location.origin);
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
    if (entry && typeof entry[2] === "string") {
      payload = JSON.parse(entry[2]);
      break;
    }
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
    return {
      ok: true,
      notebookId: null,
      title: "",
      sourceCount: 0,
      maxSources,
      reservedSlots,
      freeSlots: maxSources,
      usableSlots: Math.max(0, maxSources - reservedSlots),
      notebookCount: 0,
    };
  }
  const chosen =
    (preferredNotebookId && items.find(n => n?.[2] === preferredNotebookId)) || items[0];
  const sources = Array.isArray(chosen?.[1]) ? chosen[1] : [];
  return {
    ok: true,
    notebookId: typeof chosen?.[2] === "string" ? chosen[2] : null,
    title: typeof chosen?.[0] === "string" ? chosen[0] : "",
    sourceCount: sources.length,
    maxSources,
    reservedSlots,
    freeSlots: Math.max(0, maxSources - sources.length),
    usableSlots: Math.max(0, maxSources - reservedSlots - sources.length),
    notebookCount: items.length,
  };
}
async function fetchNotebookLmStatus() {
  const saved = await chrome.storage.local.get(["nblmNotebookId"]);
  const preferredNotebookId = typeof saved.nblmNotebookId === "string" ? saved.nblmNotebookId : null;
  try {
    const tabs = await chrome.tabs.query({ url: ["https://notebook.google.com/*"] });
    for (const t of tabs) {
      if (!Number.isInteger(t.id)) continue;
      try {
        const [res] = await chrome.scripting.executeScript({
          target: { tabId: t.id },
          world: "MAIN",
          func: readNotebookLmCapacity,
          args: preferredNotebookId
            ? [NBLM_MAX_SOURCES, NBLM_RESERVED_SLOTS, preferredNotebookId]
            : [NBLM_MAX_SOURCES, NBLM_RESERVED_SLOTS],
        });
        if (res?.result?.ok === true) {
          const info = { ...res.result, updatedAt: Date.now() };
          await chrome.storage.local.set({
            ...(info.notebookId ? { nblmNotebookId: info.notebookId } : {}),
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
  const s = await chrome.storage.local.get([
    "nblmSourceCount",
    "nblmMaxSources",
    "nblmReservedSlots",
    "nblmUsableSlots",
    "nblmTitle",
    "nblmUpdatedAt",
  ]);
  if (Number.isInteger(s.nblmSourceCount)) {
    const maxSources = Number.isInteger(s.nblmMaxSources) ? s.nblmMaxSources : NBLM_MAX_SOURCES;
    const reservedSlots = Number.isInteger(s.nblmReservedSlots) ? s.nblmReservedSlots : NBLM_RESERVED_SLOTS;
    return {
      ok: true,
      live: false,
      title: s.nblmTitle || "",
      sourceCount: s.nblmSourceCount,
      maxSources,
      reservedSlots,
      freeSlots: Math.max(0, maxSources - s.nblmSourceCount),
      usableSlots: Number.isInteger(s.nblmUsableSlots)
        ? s.nblmUsableSlots
        : Math.max(0, maxSources - reservedSlots - s.nblmSourceCount),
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
async function runBackgroundJob({ mode, selected = "", concurrency, includeExperimental = false }) {
  if (runningPromise) throw Error("Sync already running");
  const effectiveConcurrency = clampConcurrency(concurrency ?? (await getSavedConcurrency()));
  await chrome.storage.local.set({ [CONCURRENCY_KEY]: effectiveConcurrency });
  const { accounts, unavailable } = await refreshDiscovery(includeExperimental);
  if (selected && !accounts.has(selected)) throw Error("Selected account unavailable");
  if (!accounts.size) throw Error("No accounts available");
  const targetCount = selected ? 1 : accounts.size;
  currentState = {
    running: true,
    mode,
    concurrency: effectiveConcurrency,
    totalAccounts: targetCount,
    doneAccounts: 0,
    failedAccounts: 0,
    skippedAccounts: 0,
    unavailableTabs: unavailable.length,
    accounts: {},
    totals: { new: 0, changed: 0, skipped: 0, filesVerified: 0 },
    message:
      (mode === "memory" ? "Memory sync" : mode === "resume" ? "Resuming" : "Syncing") +
      " " +
      targetCount +
      " accounts (concurrency " +
      effectiveConcurrency +
      ")…",
    updatedAt: Date.now(),
  };
  await scheduleSave(true);
  try {
    chrome.alarms?.create?.(KEEPALIVE_ALARM, { periodInMinutes: 0.5 });
  } catch {}
  const onAccountState = (key, st) => {
    currentState.accounts[key] = { ...(currentState.accounts[key] || {}), ...st };
    recomputeCounts();
    scheduleSave(false);
  };
  runningPromise = (async () => {
    try {
      if (mode === "memory") {
        const results = await syncMemoryAccounts({
          accounts,
          selected,
          invoke: invokeTab,
          send: sendNative,
          concurrency: effectiveConcurrency,
          onAccountState,
        });
        const ok = results.filter(r => r.ok);
        const rev = ok.reduce((n, r) => n + (r.revisions || 0), 0);
        const parts = ok.length ? Math.max(...ok.map(r => r.parts || 0)) : 0;
        const skipped = results.filter(r => r.unsupported);
        const failed = results.filter(r => !r.ok && !r.unsupported);
        currentState.message =
          "Memory · " +
          ok.length +
          "/" +
          results.length +
          " accounts synced\nRevisions +" +
          rev +
          " · NB Memory parts " +
          parts +
          (skipped.length ? "\nUnsupported: " + skipped.length : "") +
          (failed.length ? "\nFailed: " + failed.length : "");
      } else {
        const { results, totals } = await syncAccounts({
          accounts,
          selected,
          resume: mode === "resume",
          invoke: invokeTab,
          send: sendNative,
          syncBatch,
          concurrency: effectiveConcurrency,
          onAccountState,
          progress: (_entry, _r, t) => {
            currentState.totals = { ...t };
            scheduleSave(false);
          },
        });
        currentState.totals = { ...totals };
        const failed = results.filter(r => !r.ok);
        currentState.message =
          results.length -
          failed.length +
          "/" +
          results.length +
          " accounts locally prepared\n" +
          Object.entries(totals)
            .map(([k, v]) => k + " " + v)
            .join(" · ") +
          (failed.length ? "\nFailed: " + failed.length + " (Resume continues pending accounts.)" : "") +
          (unavailable.length ? "\n" + unavailable.length + " unavailable tabs (not synced)." : "");
      }
    } catch (err) {
      currentState.message = "Stopped · " + (err?.message || "unexpected error");
    } finally {
      currentState.running = false;
      recomputeCounts();
      runningPromise = null;
      try {
        chrome.alarms?.clear?.(KEEPALIVE_ALARM);
      } catch {}
      closeNativeWhenIdle();
      await scheduleSave(true);
    }
  })();
  return { ok: true, started: true, state: currentState };
}

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  (async () => {
    if (!msg || typeof msg.type !== "string") {
      sendResponse({ ok: false, error: "Invalid message" });
      return;
    }
    if (msg.type === "status") {
      await hydrateState();
      sendResponse({ ok: true, state: currentState });
      return;
    }
    if (msg.type === "refresh") {
      await hydrateState();
      const { accounts, unavailable } = await refreshDiscovery(msg.includeExperimental === true);
      sendResponse({
        ok: true,
        accounts: serializeDiscovered(accounts),
        unavailable: unavailable.length,
        concurrency: currentState.concurrency,
        state: currentState,
      });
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
      sendResponse(
        await runBackgroundJob({
          mode,
          selected: typeof msg.selected === "string" ? msg.selected : "",
          concurrency: msg.concurrency,
          includeExperimental: msg.includeExperimental === true,
        }),
      );
      return;
    }
    sendResponse({ ok: false, error: "Unknown command" });
  })().catch(err => sendResponse({ ok: false, error: err?.message || "Background error" }));
  return true;
});
