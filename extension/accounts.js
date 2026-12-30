// Discover accounts from the actual document in each tab, including Brave containers.
// Never read a default cookie jar or use a Gmail address as the archive identity.
const DEFAULT_CONCURRENCY = 4;
const MAX_CONCURRENCY = 16;
const DEFAULT_FILE_CONCURRENCY = 2;

// Listing or reading a large account takes many requests. Each request has its own 30s
// timeout inside the adapter; these only stop a hung tab and stay below MV3's 5 minutes.
const OP_TIMEOUTS_MS = { list: 290000, read: 290000, file: 290000, "file-chunk": 120000, memory: 120000 };
const NETWORK_RETRY_WAITS_MS = [2000, 5000];

const DEFAULT_SERVICE_LIMITS = {
  claude: {
    maxConcurrent: 2,
    minIntervalMs: 0,
    timeoutMs: 45000,
    maxRetries: 3,
    baseBackoffMs: 250,
    maxBackoffMs: 8000,
  },
  claude_duet: {
    maxConcurrent: 2,
    minIntervalMs: 0,
    timeoutMs: 45000,
    maxRetries: 3,
    baseBackoffMs: 250,
    maxBackoffMs: 8000,
  },
  gemini: {
    maxConcurrent: 2,
    minIntervalMs: 0,
    timeoutMs: 45000,
    maxRetries: 3,
    baseBackoffMs: 250,
    maxBackoffMs: 8000,
  },
  chatgpt: {
    maxConcurrent: 3,
    minIntervalMs: 0,
    timeoutMs: 60000,
    maxRetries: 3,
    baseBackoffMs: 300,
    maxBackoffMs: 10000,
  },
  chatgpt_dots: {
    maxConcurrent: 1,
    minIntervalMs: 0,
    timeoutMs: 30000,
    maxRetries: 2,
    baseBackoffMs: 300,
    maxBackoffMs: 5000,
  },
  chatgpt_codex: {
    maxConcurrent: 2,
    minIntervalMs: 0,
    timeoutMs: 45000,
    maxRetries: 3,
    baseBackoffMs: 300,
    maxBackoffMs: 8000,
  },
  ai_studio: {
    maxConcurrent: 2,
    minIntervalMs: 0,
    timeoutMs: 45000,
    maxRetries: 3,
    baseBackoffMs: 250,
    maxBackoffMs: 8000,
  },
};

const DEFAULT_SERVICE_CAPABILITIES = {
  claude: { memory: true, files: true, fileBytes: true },
  claude_duet: { memory: true, files: true, fileBytes: true },
  gemini: { memory: true, files: false, fileBytes: false },
  chatgpt: { memory: true, files: true, fileBytes: true },
  chatgpt_dots: { memory: true, files: false, fileBytes: false },
  chatgpt_codex: { memory: true, files: false, fileBytes: false },
  ai_studio: { memory: false, files: false, fileBytes: false },
};

function getCapabilities(provider) {
  const key = typeof provider === "string" ? provider : provider?.key;
  const base = DEFAULT_SERVICE_CAPABILITIES[key] || { memory: false, files: false, fileBytes: false };
  const override =
    provider && typeof provider === "object" && provider.capabilities && typeof provider.capabilities === "object"
      ? provider.capabilities
      : null;
  if (!override) return { ...base };
  return {
    memory: override.memory === true,
    files: override.files === true,
    fileBytes: override.fileBytes === true,
  };
}

function clampConcurrency(value, fallback = DEFAULT_CONCURRENCY) {
  const n = Math.floor(Number(value));
  if (!Number.isFinite(n) || n < 1) return fallback;
  return Math.min(n, MAX_CONCURRENCY);
}

function sleep(ms) {
  if (!ms || ms <= 0 || typeof setTimeout !== "function") return Promise.resolve();
  return new Promise(resolve => setTimeout(resolve, ms));
}

function withTimeout(promiseFactory, timeoutMs, label) {
  if (!timeoutMs || timeoutMs <= 0 || typeof setTimeout !== "function") {
    return Promise.resolve().then(() => promiseFactory(null));
  }
  const controller = typeof AbortController === "function" ? new AbortController() : null;
  return new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      try {
        controller?.abort();
      } catch {}
      const err = new Error(label + " timed out after " + timeoutMs + "ms");
      err.code = "TIMEOUT";
      reject(err);
    }, timeoutMs);
    Promise.resolve()
      .then(() => promiseFactory(controller?.signal || null))
      .then(
        value => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          resolve(value);
        },
        err => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          reject(err);
        },
      );
  });
}

function createSemaphore(max) {
  const limit = Math.max(1, Math.floor(Number(max) || 1));
  let active = 0;
  const queue = [];
  return async function acquire(fn) {
    if (active >= limit) {
      await new Promise(resolve => queue.push(resolve));
    }
    active++;
    try {
      return await fn();
    } finally {
      active--;
      const next = queue.shift();
      if (next) next();
    }
  };
}

function extractRetryAfterMs(err) {
  if (err && Number.isFinite(err.retryAfterMs) && err.retryAfterMs > 0) return err.retryAfterMs;
  const msg = String(err?.message || err || "");
  const m = msg.match(/retry[- ]after[:\s]+(\d+(?:\.\d+)?)\s*(ms|s)?/i);
  if (m) {
    const num = Number(m[1]);
    if (Number.isFinite(num) && num > 0) return m[2] === "ms" ? num : Math.ceil(num * 1000);
  }
  return 0;
}

function isRateLimitError(err) {
  if (!err) return false;
  if (err.status === 429 || err.code === 429 || err.code === "RATE_LIMIT") return true;
  const msg = String(err.message || err).toLowerCase();
  return (
    /\b429\b/.test(msg) ||
    msg.includes("rate limit") ||
    msg.includes("too many requests") ||
    msg.includes("quota exceeded")
  );
}

// No answer at all. Every adapter operation only reads, so it is safe to repeat.
function isNetworkError(err) {
  if (!err) return false;
  if (err.name === "TimeoutError" || err.name === "AbortError") return true;
  return /^(failed to fetch|networkerror|network error|load failed|fetch failed)/i.test(String(err.message || ""));
}

function isRetryableError(err) {
  if (!err) return false;
  if (isRateLimitError(err)) return true;
  if (err.code === "TIMEOUT") return true;
  if (isNetworkError(err)) return true;
  if (err.status === 502 || err.status === 503 || err.status === 504) return true;
  return false;
}

function isNonRetryableError(err) {
  if (!err) return false;
  const msg = String(err.message || err);
  return (
    msg.includes("Account mismatch") ||
    msg.includes("Account is no longer available") ||
    msg.includes("Account switched") ||
    msg.includes("identity changed") ||
    msg.includes("identity mismatch") ||
    msg.includes("Native account binding mismatch") ||
    msg.includes("Native host rejected") ||
    msg.includes("not verified") ||
    msg.includes("not authorized") ||
    msg.includes("unavailable in same-origin")
  );
}

function createServiceLimiter(service, overrides = {}) {
  const base = DEFAULT_SERVICE_LIMITS[service] || {
    maxConcurrent: 2,
    minIntervalMs: 0,
    timeoutMs: 45000,
    maxRetries: 2,
    baseBackoffMs: 250,
    maxBackoffMs: 8000,
  };
  const cfg = {
    ...base,
    opTimeouts: overrides.timeoutMs === undefined ? OP_TIMEOUTS_MS : {},
    networkWaitsMs: NETWORK_RETRY_WAITS_MS,
    ...overrides,
  };
  const sem = createSemaphore(cfg.maxConcurrent);
  let nextAllowedAt = 0;
  let cooldownUntil = 0;
  let rateLimitHits = 0;

  return {
    service,
    config: cfg,
    stats() {
      return { rateLimitHits, cooldownUntil };
    },
    async run(fn, op = "op") {
      let attempt = 0;
      const timeoutMs = cfg.opTimeouts[op] ?? cfg.timeoutMs;
      while (true) {
        try {
          return await sem(async () => {
            const waitUntil = Math.max(nextAllowedAt, cooldownUntil);
            const now = Date.now();
            if (waitUntil > now) await sleep(waitUntil - now);
            if (cfg.minIntervalMs > 0) {
              nextAllowedAt = Date.now() + cfg.minIntervalMs;
            }
            return await withTimeout(fn, timeoutMs, service + ":" + op);
          });
        } catch (err) {
          const network = isNetworkError(err);
          // A long operation that timed out once is worth one more try, not three.
          const retries = network ? cfg.networkWaitsMs.length
            : err?.code === "TIMEOUT" && timeoutMs > cfg.timeoutMs ? 1 : cfg.maxRetries;
          if (isNonRetryableError(err) || !isRetryableError(err) || attempt >= retries) {
            throw err;
          }
          attempt++;
          const is429 = isRateLimitError(err);
          if (is429) rateLimitHits++;
          const exp = Math.min(cfg.maxBackoffMs, cfg.baseBackoffMs * Math.pow(2, attempt - 1));
          const retryAfter = extractRetryAfterMs(err);
          const delay = network ? cfg.networkWaitsMs[attempt - 1] : Math.max(retryAfter, exp);
          if (is429) {
            cooldownUntil = Math.max(cooldownUntil, Date.now() + delay);
          }
          await sleep(delay);
        }
      }
    },
  };
}

async function discoverAccounts(tabs, providers, invoke, options = {}) {
  const includeExperimental = options?.includeExperimental === true;
  const accounts = new Map(),
    unavailable = [];
  for (const t of tabs) {
    let matched;
    try {
      matched = providers[new URL(t.url).hostname];
    } catch {
      continue;
    }
    if (!matched || !Number.isInteger(t.id)) continue;
    const providerList = Array.isArray(matched) ? matched : [matched];
    let icon = "";
    try {
      if (new URL(t.favIconUrl).origin === new URL(t.url).origin) icon = t.favIconUrl;
    } catch {}
    let anyOk = false;
    let lastTab = null;
    for (const provider of providerList) {
      if (!provider || (provider.experimental === true && !includeExperimental)) continue;
      const tab = {
        id: t.id,
        provider,
        ...(typeof t.cookieStoreId === "string" && t.cookieStoreId ? { cookieStoreId: t.cookieStoreId } : {}),
        ...(Number.isInteger(t.windowId) ? { windowId: t.windowId } : {}),
      };
      lastTab = tab;
      try {
        const info = await invoke(tab, "account-info");
        // Shared sign-in proves identity, not that the optional service is in use.
        if (provider.requiresContent && info?.hasContent !== true) continue;
        const account = info?.id;
        const label = typeof info?.label === "string" ? info.label : "";
        if (typeof account !== "string" || !account.length) throw Error("Unknown account");
        const key = provider.key + ":" + account;
        if (!accounts.has(key))
          accounts.set(key, {
            provider,
            account,
            label,
            icon,
            tabs: [],
            containers: [],
            capabilities: getCapabilities(provider),
          });
        const entry = accounts.get(key);
        if (!entry.label && label) entry.label = label;
        if (!entry.icon && icon) entry.icon = icon;
        if (!entry.tabs.some(x => x.id === tab.id && (x.cookieStoreId || "") === (tab.cookieStoreId || "")))
          entry.tabs.push(tab);
        if (tab.cookieStoreId && !entry.containers.includes(tab.cookieStoreId))
          entry.containers.push(tab.cookieStoreId);
        anyOk = true;
      } catch {}
    }
    if (!anyOk && lastTab) unavailable.push(lastTab);
  }
  return { accounts, unavailable };
}

async function boundInvoke(entry, invoke, op, account, item, taintedTabs = null) {
  if (account !== entry.account) throw Error("Account mismatch");
  if (entry.provider) {
    const caps = getCapabilities(entry.provider);
    const svc = entry.provider.key || "unknown";
    if (op === "memory" && !caps.memory) {
      throw Error("Memory sync is not verified for " + svc);
    }
    if ((op === "file" || op === "file-chunk") && !caps.fileBytes) {
      throw Error("File bytes download is not verified for " + svc);
    }
  }
  const tainted = taintedTabs || new Set();
  let sawSwitch = false,
    failure = null;
  for (const tab of entry.tabs) {
    if (tainted.has(tab.id)) continue;
    let current;
    try {
      current = await invoke(tab, "identify");
    } catch (error) {
      failure = error;
      continue;
    }
    if (current !== account) {
      tainted.add(tab.id);
      sawSwitch = true;
      continue;
    }
    return invoke(tab, op, account, item);
  }
  if (sawSwitch) throw Error("Account switched");
  // Keep the real cause: a network or rate-limit error must stay retryable.
  if (failure && isRetryableError(failure)) throw failure;
  throw Error("Account is no longer available" + (failure?.message ? " (" + failure.message + ")" : ""));
}

// A 429 pauses that one account. The state survives restarts when `save` persists it.
function createCooldowns(state = {}, save = () => {}) {
  return {
    until(key) {
      return state[key]?.until > Date.now() ? state[key].until : 0;
    },
    start(key, error) {
      const hits = (state[key]?.hits || 0) + 1;
      const backoff = Math.min(600000, 30000 * 2 ** Math.min(hits - 1, 5));
      state[key] = { hits, until: Date.now() + Math.max(backoff, extractRetryAfterMs(error)) };
      save(state);
    },
    clear(key) {
      if (!state[key]) return;
      delete state[key];
      save(state);
    },
  };
}

function cooldownMessage(until) {
  return "Rate limited. Try again after " + new Date(until).toLocaleTimeString() + ".";
}

function interleaveByService(entries) {
  const buckets = new Map();
  for (const item of entries) {
    const svc = item[1].provider.key;
    if (!buckets.has(svc)) buckets.set(svc, []);
    buckets.get(svc).push(item);
  }
  const out = [];
  let added = true;
  while (added) {
    added = false;
    for (const list of buckets.values()) {
      if (list.length) {
        out.push(list.shift());
        added = true;
      }
    }
  }
  return out;
}

function getServiceLimiter(limiters, service, serviceLimits) {
  if (!limiters.has(service)) {
    const overrides = (serviceLimits && serviceLimits[service]) || {};
    limiters.set(service, createServiceLimiter(service, overrides));
  }
  return limiters.get(service);
}

async function runBoundedPool(entries, concurrency, worker) {
  const limit = Math.min(entries.length, clampConcurrency(concurrency));
  if (limit === 0) return;
  let cursor = 0;
  const runners = [];
  for (let i = 0; i < limit; i++) {
    runners.push(
      (async () => {
        while (true) {
          const idx = cursor++;
          if (idx >= entries.length) return;
          await worker(entries[idx], idx);
        }
      })(),
    );
  }
  await Promise.all(runners);
}

async function syncAccounts({
  accounts,
  selected = "",
  resume = false,
  invoke,
  send,
  progress = () => {},
  syncBatch,
  concurrency = DEFAULT_CONCURRENCY,
  fileConcurrency = DEFAULT_FILE_CONCURRENCY,
  serviceLimits = null,
  onAccountState = () => {},
  signal = null,
  cooldowns = null,
}) {
  if (selected && !accounts.has(selected)) throw Error("Unknown account selection");
  const rawQueue = [];
  for (const [key, entry] of accounts) {
    if (selected && selected !== key) continue;
    rawQueue.push([key, entry]);
  }
  const queue = interleaveByService(rawQueue);

  const results = [];
  const totals = { new: 0, changed: 0, skipped: 0, filesVerified: 0, filesPending: 0 };
  const activeKeys = new Set();
  const limiters = new Map();
  const fileSem = createSemaphore(clampConcurrency(fileConcurrency, DEFAULT_FILE_CONCURRENCY));
  const effectiveConcurrency = clampConcurrency(concurrency, DEFAULT_CONCURRENCY);

  for (const [key, entry] of queue) {
    onAccountState(key, {
      key,
      service: entry.provider.key,
      account: entry.account,
      label: entry.label || "",
      status: "queued",
      done: 0,
      total: 0,
      error: null,
    });
  }

  await runBoundedPool(queue, effectiveConcurrency, async ([key, entry]) => {
    if (signal?.aborted) {
      results.push({ key, ok: false, error: "Cancelled" });
      onAccountState(key, {
        key,
        service: entry.provider.key,
        account: entry.account,
        label: entry.label || "",
        status: "cancelled",
        error: "Cancelled",
      });
      return;
    }
    if (activeKeys.has(key)) return;
    activeKeys.add(key);

    const limiter = getServiceLimiter(limiters, entry.provider.key, serviceLimits);
    const taintedTabs = new Set();
    const accTotals = { new: 0, changed: 0, skipped: 0, filesVerified: 0, filesPending: 0 };
    let restart = !resume;
    let lastReport = { total: 0, done: 0, new: 0, changed: 0, skipped: 0, filesVerified: 0, filesPending: 0 };

    onAccountState(key, {
      key,
      service: entry.provider.key,
      account: entry.account,
      label: entry.label || "",
      status: "running",
      done: 0,
      total: 0,
      error: null,
    });

    const failures = new Map();
    try {
      const pausedUntil = cooldowns?.until(key);
      if (pausedUntil) throw Error(cooldownMessage(pausedUntil));
      do {
        if (signal?.aborted) throw Error("Cancelled");
        const report = await syncBatch({
          service: entry.provider.key,
          account: entry.account,
          invoke: (...a) => boundInvoke(entry, invoke, ...a, taintedTabs),
          send,
          restart,
          label: entry.label || "",
          limit: 3,
          failures,
          fileLimit: fn => fileSem(fn),
          rateLimit: (fn, op) => limiter.run(fn, op),
          progress: r => {
            lastReport = r;
            onAccountState(key, {
              key,
              service: entry.provider.key,
              account: entry.account,
              label: entry.label || "",
              status: "running",
              done: r.done || 0,
              total: r.total || 0,
              fileBytes: r.fileBytes || 0,
              fileTotalBytes: r.fileTotalBytes || 0,
              error: null,
              ...(r.warning ? { warning: r.warning } : {}),
            });
            progress(entry, r, totals, results);
          },
        });
        for (const k in totals) {
          const delta = Number(report[k]) || 0;
          totals[k] += delta;
          accTotals[k] += delta;
        }
        lastReport = report;
        restart = false;
      } while (!lastReport.prepared);
      if (failures.memory) throw Error("Chats prepared. Memory sync failed: " + failures.memory);
      cooldowns?.clear(key);

      results.push({ key, ok: true, totals: accTotals });
      onAccountState(key, {
        key,
        service: entry.provider.key,
        account: entry.account,
        label: entry.label || "",
        status: "done",
        done: lastReport.done || lastReport.total || 0,
        total: lastReport.total || 0,
        totals: accTotals,
        error: null,
      });
    } catch (err) {
      // The pause notice itself must not lengthen the pause.
      if (isRateLimitError(err) && !cooldowns?.until(key)) cooldowns?.start(key, err);
      const errorMsg = err?.message || "Sync failed";
      results.push({ key, ok: false, error: errorMsg });
      onAccountState(key, {
        key,
        service: entry.provider.key,
        account: entry.account,
        label: entry.label || "",
        status: "error",
        done: lastReport.done || 0,
        total: lastReport.total || 0,
        error: errorMsg,
      });
    } finally {
      activeKeys.delete(key);
    }
  });

  const serviceStats = {};
  for (const [svc, lim] of limiters) serviceStats[svc] = lim.stats();
  return { results, totals, serviceStats, concurrency: effectiveConcurrency };
}

async function syncMemoryAccounts({
  accounts,
  selected = "",
  invoke,
  send,
  concurrency = DEFAULT_CONCURRENCY,
  serviceLimits = null,
  onAccountState = () => {},
  signal = null,
  cooldowns = null,
}) {
  if (selected && !accounts.has(selected)) throw Error("Unknown account selection");
  const rawQueue = [];
  for (const [key, entry] of accounts) {
    if (selected && selected !== key) continue;
    rawQueue.push([key, entry]);
  }
  const queue = interleaveByService(rawQueue);

  const results = [];
  const activeKeys = new Set();
  const limiters = new Map();
  const effectiveConcurrency = clampConcurrency(concurrency, DEFAULT_CONCURRENCY);

  for (const [key, entry] of queue) {
    onAccountState(key, {
      key,
      service: entry.provider.key,
      account: entry.account,
      label: entry.label || "",
      status: "queued",
      error: null,
    });
  }

  await runBoundedPool(queue, effectiveConcurrency, async ([key, entry]) => {
    if (signal?.aborted) {
      results.push({ key, ok: false, error: "Cancelled" });
      return;
    }
    if (activeKeys.has(key)) return;
    activeKeys.add(key);

    const caps = getCapabilities(entry.provider);
    if (!caps.memory) {
      const reason = "Memory sync is not verified for " + entry.provider.key;
      results.push({ key, ok: false, unsupported: true, error: reason });
      onAccountState(key, {
        key,
        service: entry.provider.key,
        account: entry.account,
        label: entry.label || "",
        status: "unsupported",
        error: reason,
      });
      activeKeys.delete(key);
      return;
    }

    const limiter = getServiceLimiter(limiters, entry.provider.key, serviceLimits);
    const taintedTabs = new Set();
    onAccountState(key, {
      key,
      service: entry.provider.key,
      account: entry.account,
      label: entry.label || "",
      status: "running",
      error: null,
    });

    try {
      const pausedUntil = cooldowns?.until(key);
      if (pausedUntil) throw Error(cooldownMessage(pausedUntil));
      const mem = await limiter.run(
        () => boundInvoke(entry, invoke, "memory", entry.account, undefined, taintedTabs),
        "memory",
      );
      if (mem?.op !== "memory" || mem.service !== entry.provider.key || mem.account !== entry.account) {
        throw Error("Memory identity mismatch");
      }
      const res = await send({ ...mem, version: 1, service: entry.provider.key, account: entry.account });
      if (res?.ok !== true)
        throw Error(res?.error ? "Native host rejected memory: " + res.error : "Native host rejected memory");
      results.push({ key, ok: true, revisions: res.revisions || 0, parts: res.parts || 0 });
      onAccountState(key, {
        key,
        service: entry.provider.key,
        account: entry.account,
        label: entry.label || "",
        status: "done",
        revisions: res.revisions || 0,
        parts: res.parts || 0,
        error: null,
      });
    } catch (err) {
      if (isRateLimitError(err) && !cooldowns?.until(key)) cooldowns?.start(key, err);
      const errorMsg = err?.message || "Memory sync failed";
      results.push({ key, ok: false, error: errorMsg });
      onAccountState(key, {
        key,
        service: entry.provider.key,
        account: entry.account,
        label: entry.label || "",
        status: "error",
        error: errorMsg,
      });
    } finally {
      activeKeys.delete(key);
    }
  });

  return results;
}
