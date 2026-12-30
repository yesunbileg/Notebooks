// Browser-free Google session provider backed by Linux Secret Service (secret-tool).
// Never writes cookies/tokens to disk, logs, or repo files. Never falls back to a browser.
import { spawnSync } from "node:child_process";
import { directSession } from "./direct.mjs";

const KEYRING_SERVICE = "notebooks-google";
const ACCOUNT_RE = /^\d{21}$/;
const DOC_ID_RE = /^[\w-]{20,150}$/;
const ALLOWED_ORIGINS = new Set([
  "https://docs.google.com",
  "https://notebook.google.com",
  "https://drive.google.com",
  "https://drive.usercontent.google.com",
]);

function checkAccount(account) {
  if (!ACCOUNT_RE.test(account || "")) throw Error("Valid 21-digit Google Account ID required");
}

function parseCookieInput(raw) {
  const trimmed = String(raw || "").trim();
  if (!trimmed) throw Error("Empty cookie input");
  if (trimmed.startsWith("[")) {
    const arr = JSON.parse(trimmed);
    if (!Array.isArray(arr)) throw Error("Invalid JSON cookie array");
    const pairs = [];
    for (const c of arr) {
      if (c && typeof c.name === "string" && typeof c.value === "string" && c.name) {
        const d = String(c.domain || "");
        if (!d || d === "google.com" || d === ".google.com" || d === "docs.google.com" || d === "notebook.google.com" || d.endsWith(".google.com")) {
          pairs.push([c.name, c.value]);
        }
      }
    }
    if (!pairs.length) throw Error("No matching Google cookies found");
    return Object.fromEntries(pairs);
  }
  const map = {};
  const cleaned = trimmed.replace(/^cookie:\s*/i, "");
  for (const part of cleaned.split(/;\s*/)) {
    const eq = part.indexOf("=");
    if (eq > 0) {
      const k = part.slice(0, eq).trim();
      const v = part.slice(eq + 1).trim();
      if (k) map[k] = v;
    }
  }
  if (!Object.keys(map).length) throw Error("No valid cookie pairs found");
  return map;
}

function formatCookieHeader(map) {
  return Object.entries(map).map(([k, v]) => `${k}=${v}`).join("; ");
}

function applySetCookies(map, headers) {
  const list = typeof headers?.getSetCookie === "function"
    ? headers.getSetCookie()
    : headers?.get?.("set-cookie")
      ? [headers.get("set-cookie")]
      : [];
  let changed = false;
  for (const line of list) {
    const first = String(line || "").split(";")[0];
    const eq = first.indexOf("=");
    if (eq <= 0) continue;
    const k = first.slice(0, eq).trim();
    const v = first.slice(eq + 1).trim();
    if (!k) continue;
    if (v === "" && map[k] !== undefined) {
      delete map[k];
      changed = true;
    } else if (v !== "" && map[k] !== v) {
      map[k] = v;
      changed = true;
    }
  }
  return changed;
}

export function storeSessionCookie(account, rawInput) {
  checkAccount(account);
  const map = parseCookieInput(rawInput);
  const header = formatCookieHeader(map);
  const r = spawnSync("secret-tool", [
    "store",
    "--label=Notebooks Google Session",
    "service", KEYRING_SERVICE,
    "account", account,
  ], { input: header, encoding: "utf8", timeout: 10000 });
  if (r.status !== 0) throw Error("secret-tool store failed");
  return { stored: true, account, cookieCount: Object.keys(map).length };
}

export function loadSessionCookie(account) {
  checkAccount(account);
  const r = spawnSync("secret-tool", [
    "lookup",
    "service", KEYRING_SERVICE,
    "account", account,
  ], { encoding: "utf8", timeout: 10000 });
  if (r.status !== 0 || !r.stdout || !r.stdout.trim()) {
    throw Error("No stored Google session in keyring for account");
  }
  return r.stdout.trim();
}

function extractBalancedJson(text, startIdx) {
  const open = text[startIdx];
  const close = open === "{" ? "}" : open === "[" ? "]" : "";
  if (!close) return null;
  let depth = 0, inStr = false, esc = false;
  for (let i = startIdx; i < text.length; i++) {
    const ch = text[i];
    if (inStr) {
      if (esc) esc = false;
      else if (ch === "\\") esc = true;
      else if (ch === '"') inStr = false;
      continue;
    }
    if (ch === '"') { inStr = true; continue; }
    if (ch === open) depth++;
    else if (ch === close) {
      depth--;
      if (depth === 0) return text.slice(startIdx, i + 1);
    }
  }
  return null;
}

function matchJsonStringField(html, key) {
  const re = new RegExp(`"${key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}"\\s*:\\s*"((?:\\\\.|[^"\\\\])*)"`);
  const m = html.match(re);
  if (!m) return null;
  return JSON.parse(`"${m[1]}"`);
}

export function parseNotebookHtml(html, expectedAccount) {
  checkAccount(expectedAccount);
  if (typeof html !== "string" || !html.length) throw Error("Empty NotebookLM HTML");
  const wizIdx = html.indexOf("WIZ_global_data");
  let scope = html;
  if (wizIdx >= 0) {
    const brace = html.indexOf("{", wizIdx);
    if (brace >= 0) {
      const raw = extractBalancedJson(html, brace);
      if (raw) scope = raw;
    }
  }
  const S06Grb = matchJsonStringField(scope, "S06Grb");
  const W3Yyqf = matchJsonStringField(scope, "W3Yyqf");
  const SNlM0e = matchJsonStringField(scope, "SNlM0e");
  const cfb2h = matchJsonStringField(scope, "cfb2h");
  const FdrFJe = matchJsonStringField(scope, "FdrFJe");
  if (!S06Grb || !W3Yyqf || S06Grb !== W3Yyqf) {
    throw Error("NotebookLM session invalid or account unreadable");
  }
  if (S06Grb !== expectedAccount) throw Error("NotebookLM account mismatch");
  if (!SNlM0e || !cfb2h || !FdrFJe) throw Error("NotebookLM CSRF/build tokens missing");
  return { S06Grb, W3Yyqf, SNlM0e, cfb2h, FdrFJe };
}

export function parseDocsHtml(html, id, expectedAccount) {
  checkAccount(expectedAccount);
  if (!DOC_ID_RE.test(id || "")) throw Error("Invalid document ID");
  if (typeof html !== "string" || !html.length) throw Error("Empty Google Docs HTML");
  const pid = matchJsonStringField(html, "docs-pid");
  if (!pid) throw Error("Google Docs session invalid or docs-pid missing");
  if (pid !== expectedAccount) throw Error("Google Docs account mismatch");

  let token = null;
  const infoIdx = html.indexOf('"info_params"');
  if (infoIdx >= 0) {
    const brace = html.indexOf("{", infoIdx);
    if (brace >= 0) {
      const infoRaw = extractBalancedJson(html, brace);
      if (infoRaw) token = matchJsonStringField(infoRaw, "token");
    }
  }
  if (!token) token = matchJsonStringField(html, "token");
  const sid = matchJsonStringField(html, "docs-sid") || matchJsonStringField(html, "sid");

  const chunks = [];
  const chunkRe = /DOCS_modelChunk\s*=\s*/g;
  let cm;
  while ((cm = chunkRe.exec(html)) !== null) {
    let idx = cm.index + cm[0].length;
    while (idx < html.length && /\s/.test(html[idx])) idx++;
    const raw = extractBalancedJson(html, idx);
    if (!raw) throw Error("Malformed DOCS_modelChunk payload");
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed)) chunks.push(...parsed);
    else if (parsed && typeof parsed === "object") chunks.push(parsed);
  }
  if (!chunks.length) {
    // Some newly created empty documents initialize model chunks in DOCS_modelChunkLoadStart/modelChunkParse.
    throw Error("Google Docs model chunks missing");
  }
  if (!token || !sid) throw Error("Google Docs save token or sid missing");

  const saveUrl = `https://docs.google.com/document/d/${id}/save?id=${encodeURIComponent(id)}&token=${encodeURIComponent(token)}&sid=${encodeURIComponent(sid)}`;
  return { id, "docs-pid": pid, chunks, saveUrl };
}

export function createKeyringSession({
  account,
  cookieHeader,
  fetchImpl = globalThis.fetch,
  persistRotated = true,
  timeoutMs = 30000,
} = {}) {
  checkAccount(account);
  const raw = cookieHeader !== undefined ? cookieHeader : loadSessionCookie(account);
  const jar = parseCookieInput(raw);

  const persistIfChanged = (headers) => {
    if (applySetCookies(jar, headers) && persistRotated) {
      try {
        storeSessionCookie(account, formatCookieHeader(jar));
      } catch {
        // Keep updated cookies in memory for the current run; do not log secrets.
      }
    }
  };

  const authorizedFetch = async (url, init = {}, acct = account) => {
    if (acct !== account) throw Error("Session account mismatch");
    const u = url instanceof URL ? url : new URL(url);
    if (!ALLOWED_ORIGINS.has(u.origin)) throw Error("Origin not allowed");
    const headers = new Headers(init.headers || {});
    headers.set("cookie", formatCookieHeader(jar));
    if (!headers.has("user-agent")) {
      headers.set("user-agent", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36");
    }
    const r = await fetchImpl(u, {
      ...init,
      headers,
      redirect: init.redirect || "error",
      signal: init.signal || AbortSignal.timeout(timeoutMs),
    });
    persistIfChanged(r.headers);
    return r;
  };

  const rotateCookies = async () => {
    const u = new URL("https://accounts.google.com/RotateCookies");
    const r = await fetchImpl(u, {
      method: "POST",
      redirect: "error",
      signal: AbortSignal.timeout(timeoutMs),
      headers: {
        cookie: formatCookieHeader(jar),
        "content-type": "application/json",
        origin: "https://accounts.google.com",
      },
      body: JSON.stringify([null, "-0000000000000000000"]),
    });
    persistIfChanged(r.headers);
    return { ok: r.ok, status: r.status };
  };

  const notebook = async (acct = account) => {
    if (acct !== account) throw Error("Session account mismatch");
    const r = await authorizedFetch(new URL("https://notebook.google.com/"), {
      method: "GET",
      redirect: "manual",
      headers: { accept: "text/html,application/xhtml+xml" },
    }, acct);
    if (r.status >= 300 && r.status < 400) {
      throw Error("NotebookLM session expired or redirected to login");
    }
    if (!r.ok) throw Error("NotebookLM bootstrap HTTP " + r.status);
    return parseNotebookHtml(await r.text(), account);
  };

  const document = async (id, acct = account) => {
    if (acct !== account) throw Error("Session account mismatch");
    if (!DOC_ID_RE.test(id || "")) throw Error("Invalid document ID");
    const r = await authorizedFetch(new URL(`https://docs.google.com/document/d/${id}/edit`), {
      method: "GET",
      redirect: "manual",
      headers: { accept: "text/html,application/xhtml+xml" },
    }, acct);
    if (r.status >= 300 && r.status < 400) {
      throw Error("Google Docs session expired or redirected to login");
    }
    if (!r.ok) throw Error("Google Docs bootstrap HTTP " + r.status);
    return parseDocsHtml(await r.text(), id, account);
  };

  const downloadDriveFile = async (fileId, acct = account) => {
    if (acct !== account) throw Error("Session account mismatch");
    if (!DOC_ID_RE.test(fileId || "")) throw Error("Invalid Drive file ID");
    const url = new URL(`https://drive.usercontent.google.com/download?id=${encodeURIComponent(fileId)}&export=download&confirm=t`);
    const r = await authorizedFetch(url, { method: "GET", redirect: "manual" }, acct);
    if (r.status >= 300 && r.status < 400) throw Error("Drive session expired or redirected");
    if (!r.ok) throw Error("Drive download HTTP " + r.status);
    const bytes = new Uint8Array(await r.arrayBuffer());
    const ct = r.headers.get("content-type") || "";
    if (ct.includes("text/html") && bytes.length < 16384) {
      throw Error("Drive returned HTML instead of file bytes (auth or confirm gate)");
    }
    return { fileId, contentType: ct, bytes };
  };

  const direct = directSession({ account, authorizedFetch, notebook, document });
  return Object.freeze({ ...direct, rotateCookies, downloadDriveFile });
}

// CLI mode: never prints cookies, tokens, or signed URLs.
if (import.meta.url === `file://${process.argv[1]}`) {
  const [, , cmd, account, arg1] = process.argv;
  const repoDir = process.env.NOTEBOOKS_REPO || new URL(".", import.meta.url).pathname.replace(/\/$/, "");
  const readStdin = async () => {
    const chunks = [];
    for await (const c of process.stdin) chunks.push(c);
    return Buffer.concat(chunks).toString("utf8");
  };
  try {
    if (cmd === "store") {
      const res = storeSessionCookie(account, await readStdin());
      console.log(JSON.stringify(res));
    } else if (cmd === "check") {
      const direct = createKeyringSession({ account });
      const nb = await direct.notebook(account);
      console.log(JSON.stringify({ ok: true, account: nb.S06Grb, notebookAccess: true, hasCsrf: !!nb.SNlM0e }));
    } else if (cmd === "rotate") {
      const direct = createKeyringSession({ account });
      console.log(JSON.stringify(await direct.rotateCookies()));
    } else if (cmd === "list") {
      const { notebook } = await import("./notebooklm.mjs");
      const direct = createKeyringSession({ account });
      const res = await notebook({ direct, repoDir, googleAccount: account, nblmOp: "list" });
      console.log(JSON.stringify(res, null, 2));
    } else if (cmd === "summ-dry") {
      const { notebook } = await import("./notebooklm.mjs");
      const direct = createKeyringSession({ account });
      const res = await notebook({ direct, repoDir, googleAccount: account, notebookId: arg1, nblmOp: "summ-rollover", dryRun: true });
      console.log(JSON.stringify(res, null, 2));
    } else if (cmd === "publish") {
      const { publish } = await import("./publish.mjs");
      const direct = createKeyringSession({ account });
      const res = await publish({ direct, repoDir, googleAccount: account, notebookId: arg1 });
      console.log(JSON.stringify(res, null, 2));
    } else {
      console.error("Usage: node session.mjs <store|check|rotate|list|summ-dry|publish> <21-digit-account> [notebookId]");
      process.exit(2);
    }
  } catch (err) {
    console.error("ERROR:", err?.message || "failed");
    process.exit(1);
  }
}
