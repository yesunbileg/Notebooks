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
      requiresContent: true,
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
      requiresContent: true,
      capabilities: { memory: true, files: false, fileBytes: false },
    },
    {
      name: "Codex Web",
      key: "chatgpt_codex",
      requiresContent: true,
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
let startingJob = false;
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
  totals: { new: 0, changed: 0, skipped: 0, filesVerified: 0, filesPending: 0 },
  message: "",
  updatedAt: 0,
};

async function invokeTab(tab, op, key = null, id = null) {
  const [res] = await chrome.scripting.executeScript({
    target: { tabId: tab.id },
    world: "MAIN",
    func: tab.provider.func,
    args: [op, key, id, true],
  });
  const failed = res?.result?.__nbError;
  if (failed) throw Object.assign(Error(failed.message), failed);
  if (res?.result == null) throw Error(res?.error?.message || "Unexpected response");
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
const DISCOVERY_TTL_MS = 60_000;
let lastDiscovery = null;
async function refreshDiscovery(includeExperimental = false, force = true) {
  if (!force && lastDiscovery && lastDiscovery.includeExperimental === includeExperimental && Date.now() - lastDiscovery.at < DISCOVERY_TTL_MS) {
    return lastDiscovery.result;
  }
  const tabs = await chrome.tabs.query({ url: Object.keys(PROVIDERS).map(h => "https://" + h + "/*") });
  const result = await discoverAccounts(tabs, PROVIDERS, invokeTab, { includeExperimental });
  lastDiscovery = { at: Date.now(), includeExperimental, result };
  return result;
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
const COOLDOWN_KEY = "nbCooldowns";
async function loadCooldowns() {
  let state = {};
  try {
    state = (await chrome.storage.local.get(COOLDOWN_KEY))[COOLDOWN_KEY] || {};
  } catch {}
  return createCooldowns(state, next => chrome.storage.local.set({ [COOLDOWN_KEY]: next }).catch(() => {}));
}

// Capacity is informational only. Never query a Google tab for publication state.
async function fetchNotebookLmStatus() {
  // The publisher records the fill level in the archive; older storage keys are the fallback.
  try {
    const host = await sendNative({ version: 1, op: "notebook-status" });
    if (host?.ok === true && Number.isInteger(host.sourceCount))
      return {
        ok: true,
        live: false,
        title: host.title || "",
        sourceCount: host.sourceCount,
        maxSources: NBLM_MAX_SOURCES,
        reservedSlots: NBLM_RESERVED_SLOTS,
        freeSlots: Math.max(0, NBLM_MAX_SOURCES - host.sourceCount),
        usableSlots: Math.max(0, NBLM_MAX_SOURCES - NBLM_RESERVED_SLOTS - host.sourceCount),
        updatedAt: host.updatedAt || 0,
      };
  } catch {}
  finally {
    if (!runningPromise) closeNativeWhenIdle();
  }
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
async function runBackgroundJob(options) {
  // Reserve the worker before storage and discovery yield to another start.
  if (startingJob || runningPromise) throw Error("Sync already running");
  startingJob = true;
  try {
    return await startBackgroundJob(options);
  } finally {
    startingJob = false;
  }
}
async function startBackgroundJob({ mode, selected = "", selectedKeys, concurrency, includeExperimental = false }) {
  const effectiveConcurrency = clampConcurrency(concurrency ?? (await getSavedConcurrency()));
  await chrome.storage.local.set({ [CONCURRENCY_KEY]: effectiveConcurrency });
  const { accounts: discovered, unavailable } = await refreshDiscovery(includeExperimental);
  // A job owns its selection. The discovery cache must retain every open account.
  const accounts = new Map(discovered);
  // Only process the exact sources shown when the user clicked Sync.
  if (selectedKeys !== undefined) {
    if (!Array.isArray(selectedKeys) || !selectedKeys.length || selected)
      throw Error("Invalid account selection");
    const requested = new Set(selectedKeys);
    if (selectedKeys.some(key => !accounts.has(key))) throw Error("Selected account unavailable. Refresh and retry.");
    for (const key of accounts.keys()) if (!requested.has(key)) accounts.delete(key);
  }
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
    totals: { new: 0, changed: 0, skipped: 0, filesVerified: 0, filesPending: 0 },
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
      const cooldowns = await loadCooldowns();
      if (mode === "memory") {
        const results = await syncMemoryAccounts({
          accounts,
          selected,
          invoke: invokeTab,
          send: sendNative,
          concurrency: effectiveConcurrency,
          onAccountState,
          cooldowns,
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
          cooldowns,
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
      const { accounts, unavailable } = await refreshDiscovery(msg.includeExperimental === true, msg.cached !== true);
      sendResponse({
        ok: true,
        accounts: serializeDiscovered(accounts),
        unavailable: unavailable.length,
        concurrency: currentState.concurrency,
        state: currentState,
      });
      return;
    }
    if (msg.type === "capture-session") {
      try {
        if (!chrome.cookies?.getAll) throw Error("Reload extension to enable cookies permission");
        const disc = await refreshDiscovery(false, false);
        const listAcc = disc.accounts instanceof Map
          ? [...disc.accounts.entries()].map(([key, v]) => ({ key, ...v }))
          : Array.isArray(disc.accounts)
            ? disc.accounts
            : Object.entries(disc.accounts || {}).map(([key, v]) => ({ key, ...v }));
        const candidates = listAcc.filter(a => { const s = a && (a.service || a.provider?.key); return s === "gemini" || s === "ai_studio"; }).map(a => ({ ...a, service: a.service || a.provider?.key }));
        const target = msg.selected
          ? candidates.find(a => a.key === msg.selected || a.account === msg.selected)
          : candidates[0];
        if (!target || !/^\d{21}$/.test(target.account || "")) {
          throw Error("Open a signed-in Gemini or AI Studio tab first");
        }
        const tab = target.tabs?.[0];
        // Read the cookie store that holds this very tab, not the default one.
        const storeId = tab?.cookieStoreId ||
          (await chrome.cookies.getAllCookieStores?.())?.find(s => s.tabIds?.includes(tab?.id))?.id;
        const storeOpt = storeId ? { storeId } : {};
        const merged = new Map();
        const queries = [
          { domain: "google.com", ...storeOpt },
          { url: "https://gemini.google.com/", ...storeOpt },
          { url: "https://aistudio.google.com/", ...storeOpt },
        ];
        for (const q of queries) {
          const list = await chrome.cookies.getAll(q);
          for (const c of list || []) {
            if (!c?.name || typeof c.value !== "string" || !c.value.length) continue;
            const d = String(c.domain || "");
            if (d === "google.com" || d === ".google.com" || d === "gemini.google.com" || d === "aistudio.google.com") {
              if (!merged.has(c.name) || d === ".google.com") merged.set(c.name, c.value);
            }
          }
        }
        if (!merged.has("SID") && !merged.has("__Secure-1PSID")) {
          throw Error("Missing core Google auth cookies (SID / __Secure-1PSID). Try selecting a Gemini tab or checking Brave cookie settings.");
        }
        const pairs = [...merged.entries()].map(([k, v]) => k + "=" + v);
        const header = pairs.join("; ");
        const res = await sendNative({
          version: 1,
          op: "google-session-store",
          account: target.account,
          cookies: header,
        });
        if (!res?.ok) throw Error(res?.error || "Keyring store failed");
        sendResponse({ ok: true, account: target.account, service: target.service, cookieCount: pairs.length });
      } catch (err) {
        sendResponse({ ok: false, error: err?.message || "Session capture failed" });
      }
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
          selectedKeys: msg.selectedKeys,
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
