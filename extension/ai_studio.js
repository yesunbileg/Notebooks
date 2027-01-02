async function ai_studio(op, expected, id, envelope) {
  // chrome.scripting.executeScript loses thrown errors; hand them back as data.
  if (envelope)
    return ai_studio(op, expected, id).catch(e => ({
      __nbError: { name: e?.name, message: String(e?.message || e), status: e?.status, code: e?.code, retryAfterMs: e?.retryAfterMs },
    }));
  const check = v => {
    if (!v) throw Error("Unsupported AI Studio response");
  };
  check(location.origin === "https://aistudio.google.com");
  const readConfig = () => {
    let best = null;
    for (const sc of document.scripts) {
      const t = sc.textContent || "";
      if (/"S06Grb":"\d{21}"/.test(t)) {
        const s06 = t.match(/"S06Grb":"(\d{21})"/)?.[1] || "";
        const w3 = t.match(/"W3Yyqf":"(\d{21})"/)?.[1] || "";
        const label = t.match(/"oPEP7c":"([^"]+@[^"]+)"/)?.[1] || "";
        const authuser = t.match(/"QrtxK":"(\d+)"/)?.[1] || "0";
        const apiKey = t.match(/"WIu0Nc":"(AIza[0-9A-Za-z_-]{35})"/)?.[1] || "";
        const cand = { s06, w3, label, authuser, apiKey };
        if (s06 && s06 === w3 && apiKey) return cand;
        if (!best) best = cand;
      }
    }
    return best;
  };
  const cfg = readConfig();
  check(cfg && /^\d{21}$/.test(cfg.s06) && cfg.s06 === cfg.w3);
  const key = cfg.s06;
  if (op === "identify") return key;
  if (op === "account-info") return { id: key, label: /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(cfg.label) ? cfg.label : "" };
  check(key === expected);
  const checkIdentity = () => {
    const cur = readConfig();
    check(cur && cur.s06 === key && cur.w3 === key);
    return cur;
  };
  if (op === "memory") throw Error("AI Studio persistent memory endpoint is not verified");
  if (op === "file" || op === "file-chunk")
    throw Error("AI Studio Drive attachment download is not authorized in this browser context");
  const toMs = ts => {
    if (!Array.isArray(ts) || ts.length < 2) return null;
    const sec = Number(ts[0]),
      nanos = Number(ts[1]);
    if (!Number.isFinite(sec) || !Number.isFinite(nanos) || sec < 0 || nanos < 0 || nanos >= 1e9) return null;
    const ms = Math.floor(sec * 1000 + nanos / 1e6);
    return Number.isSafeInteger(ms) && ms >= 0 && ms <= 253402300799999 ? ms : null;
  };
  const readCookie = name => {
    const parts = document.cookie.split(";");
    for (const part of parts) {
      const trimmed = part.trim();
      if (trimmed.startsWith(name + "=")) return trimmed.slice(name.length + 1);
    }
    return "";
  };
  async function rpc(method, body) {
    const cur = checkIdentity();
    check(cur.apiKey);
    const ts = Math.floor(Date.now() / 1000);
    const authParts = [];
    const schemes = [
      ["SAPISIDHASH", "SAPISID"],
      ["SAPISID1PHASH", "__Secure-1PAPISID"],
      ["SAPISID3PHASH", "__Secure-3PAPISID"],
    ];
    for (const [scheme, cname] of schemes) {
      const val = readCookie(cname);
      if (!val) continue;
      const buf = await crypto.subtle.digest("SHA-1", new TextEncoder().encode(ts + " " + val + " " + location.origin));
      const hex = [...new Uint8Array(buf)].map(b => b.toString(16).padStart(2, "0")).join("");
      authParts.push(scheme + " " + ts + "_" + hex);
    }
    check(authParts.length > 0);
    const url =
      "https://alkalimakersuite-pa.clients6.google.com/$rpc/google.internal.alkali.applications.makersuite.v1.MakerSuiteService/" +
      method;
    const timeoutOpt =
      typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
        ? { signal: AbortSignal.timeout(30000) }
        : {};
    const r = await fetch(url, {
      method: "POST",
      redirect: "error",
      credentials: "include",
      ...timeoutOpt,
      headers: {
        "content-type": "application/json+protobuf",
        authorization: authParts.join(" "),
        "x-goog-api-key": cur.apiKey,
        "x-goog-authuser": cur.authuser,
        "x-user-agent": "grpc-web-javascript/0.1",
      },
      body: JSON.stringify(body),
    });
    check(r.ok);
    checkIdentity();
    const data = await r.json();
    check(data !== null && data !== undefined);
    return data;
  }
  if (op === "list") {
    let cursor = null;
    const visited = new Set(),
      rows = new Map();
    do {
      const prev = JSON.stringify(cursor);
      check(!visited.has(prev) && visited.size < 5000);
      visited.add(prev);
      const page = await rpc("ListPrompts", cursor === null ? [100] : [100, null, cursor]);
      check(Array.isArray(page));
      check(page[0] === null || page[0] === undefined || Array.isArray(page[0]));
      check(page[1] === null || page[1] === undefined || typeof page[1] === "string");
      const list = Array.isArray(page[0]) ? page[0] : [];
      for (const row of list) {
        check(Array.isArray(row) && typeof row[0] === "string" && row[0].startsWith("prompts/"));
        check(row[4] === null || row[4] === undefined || Array.isArray(row[4]));
        const title = typeof row[4]?.[0] === "string" ? row[4][0] : "";
        const at = toMs(row[4]?.[4]?.[0]);
        // row[4][4][0] is the last change, so an unchanged prompt need not be read again.
        rows.set(row[0], at === null ? { id: row[0], title } : { id: row[0], title, at, revision: String(at) });
      }
      cursor = typeof page[1] === "string" && page[1].length > 0 ? page[1] : null;
    } while (cursor !== null);
    checkIdentity();
    return [...rows.values()];
  }
  check(op === "read" && typeof id?.id === "string" && id.id.startsWith("prompts/"));
  const bareId = id.id.slice("prompts/".length);
  check(bareId.length > 0);
  const res = await rpc("ResolveDriveResource", [bareId]);
  const root = res?.[0];
  check(Array.isArray(root) && root[0] === id.id);
  check(root[13] === null || root[13] === undefined || Array.isArray(root[13]));
  if (Array.isArray(root[13])) check(root[13][0] === null || root[13][0] === undefined || Array.isArray(root[13][0]));
  const model = typeof root[3]?.[2] === "string" && root[3][2].trim() ? root[3][2].trim() : null;
  const title = typeof root[4]?.[0] === "string" ? root[4][0] : typeof id.title === "string" ? id.title : "";
  const fallbackAt = toMs(root[4]?.[4]?.[0]);
  const chunks = Array.isArray(root[13]?.[0]) ? root[13][0] : [];
  const messages = [];
  const occurrences = new Map();
  const retract = [];
  let prevId = null;
  for (let i = 0; i < chunks.length; i++) {
    const ch = chunks[i];
    check(Array.isArray(ch));
    const rawRole = ch[8];
    const role = rawRole === "user" ? "user" : rawRole === "model" ? "assistant" : null;
    if (!role) continue;
    const at = toMs(ch[32]) ?? fallbackAt;
    const rawText = typeof ch[0] === "string" ? ch[0] : "";
    const driveImg = Array.isArray(ch[1]) && typeof ch[1][0] === "string" && ch[1][0].length > 0 ? ch[1][0] : null;
    const driveFile = Array.isArray(ch[3]) && typeof ch[3][0] === "string" && ch[3][0].length > 0 ? ch[3][0] : null;
    const fileMeta = [];
    if (driveImg)
      fileMeta.push({ id: driveImg, kind: "image", source: "ai_studio_drive_ref", status: "blocked_drive_auth" });
    if (driveFile)
      fileMeta.push({ id: driveFile, kind: "file", source: "ai_studio_drive_ref", status: "blocked_drive_auth" });
    const placeholders = [];
    if (driveImg) placeholders.push("[Drive image: " + driveImg + "]");
    if (driveFile) placeholders.push("[Drive file: " + driveFile + "]");
    const text = rawText.length > 0 ? rawText : placeholders.join(" ");
    if (!text) continue;
    // Drive chunks have no stable index after deletion or reordering.
    const identity = JSON.stringify([role, toMs(ch[32]), text, driveImg, driveFile]);
    const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(identity));
    const hex = Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, "0")).join("");
    const ordinal = occurrences.get(hex) || 0;
    occurrences.set(hex, ordinal + 1);
    const mid = "ch_" + hex + "_" + ordinal;
    // Chunk field 19 marks the model's thinking. Older versions imported it as an
    // answer, so the host is told which rows to withdraw.
    if (ch[19] === 1 || ch[19] === true) {
      retract.push({ id: mid, text });
      continue;
    }
    const msg = { id: mid, role, at, text };
    if (prevId) msg.parent = prevId;
    if (role === "assistant" && model) msg.model = model;
    if (fileMeta.length) {
      msg.hasFile = true;
      msg.fileMeta = fileMeta;
    }
    messages.push(msg);
    prevId = mid;
  }
  checkIdentity();
  return {
    version: 1,
    service: "ai_studio",
    account: key,
    id: id.id,
    title,
    sourceCount: chunks.length - retract.length,
    messages,
    ...(retract.length ? { retract } : {}),
    files: 0,
  };
}
