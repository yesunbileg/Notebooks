async function gemini(op, expected, id, envelope) {
  // chrome.scripting.executeScript loses thrown errors; hand them back as data.
  if (envelope)
    return gemini(op, expected, id).catch(e => ({
      __nbError: { name: e?.name, message: String(e?.message || e), status: e?.status, code: e?.code, retryAfterMs: e?.retryAfterMs },
    }));
  const check = v => {
    if (!v) throw Error("Unsupported Gemini response");
  };
  check(location.origin === "https://gemini.google.com");
  const active = () => window.WIZ_global_data;
  const d = active();
  check(d && /^\d{21}$/.test(d.S06Grb) && d.S06Grb === d.W3Yyqf);
  const key = d.S06Grb;
  if (op === "identify") return key;
  if (op === "account-info")
    return {
      id: key,
      label: typeof d.oPEP7c === "string" && /^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(d.oPEP7c) ? d.oPEP7c : "",
    };
  check(key === expected);
  const checkIdentity = () => {
    const cur = active();
    check(cur && cur.S06Grb === key && cur.W3Yyqf === key);
    return cur;
  };
  if (op === "file" || op === "file-chunk")
    throw Error("Gemini original attachment bytes unavailable in same-origin browser context (CORS/re-encoded)");
  const path = location.pathname.match(/^\/u\/\d+\//)?.[0] || "/";
  const toMs = ts => {
    if (!Array.isArray(ts) || ts.length < 2) return null;
    const sec = Number(ts[0]),
      nanos = Number(ts[1]);
    if (!Number.isFinite(sec) || !Number.isFinite(nanos) || sec < 0 || nanos < 0 || nanos >= 1e9) return null;
    const ms = Math.floor(sec * 1000 + nanos / 1e6);
    return Number.isSafeInteger(ms) && ms >= 0 && ms <= 253402300799999 ? ms : null;
  };
  const extractFileMeta = cand => {
    const out = [],
      seen = new Set();
    const pushMeta = (meta, source) => {
      if (!Array.isArray(meta)) return;
      const name = typeof meta[2] === "string" && meta[2].length > 0 ? meta[2] : null;
      const mime = typeof meta[11] === "string" && meta[11].length > 0 ? meta[11] : null;
      const dims = Array.isArray(meta[15]) ? meta[15] : null;
      const width = typeof dims?.[0] === "number" ? dims[0] : null;
      const height = typeof dims?.[1] === "number" ? dims[1] : null;
      const size = typeof dims?.[2] === "number" ? dims[2] : null;
      const at = toMs(meta[9]);
      if (!name && !size) return;
      const dedup = String(name || "") + ":" + String(size || "");
      if (seen.has(dedup)) return;
      seen.add(dedup);
      out.push({ name, mime, width, height, size, at, source, status: "blocked_cors_reencoded" });
    };
    const genList = cand?.[12]?.[7]?.[0];
    if (Array.isArray(genList)) {
      for (const g of genList) pushMeta(g?.[0]?.[3], "gemini_generated_image");
    }
    const c2List = cand?.[12]?.[2];
    if (Array.isArray(c2List)) {
      for (const c of c2List) pushMeta(c, "gemini_generated_image");
    }
    return out;
  };
  // Canvas files: candidate[30] = rows [id, , title, , text, , , , , file name]; the cards
  // in the answer are candidate[12][*][57] = [[[placeholder], id]].
  const withCanvas = (answer, candidate) => {
    const cards = new Map();
    for (const part of Object.values(candidate?.[12] || {}))
      for (const card of Array.isArray(part?.[57]) ? part[57] : [])
        if (typeof card?.[0]?.[0] === "string" && typeof card[1] === "string") cards.set(card[0][0], card[1]);
    const files = new Map();
    for (const row of Array.isArray(candidate?.[30]) ? candidate[30] : []) {
      if (typeof row?.[0] !== "string" || typeof row[4] !== "string" || !row[4]) continue;
      const name = [row[9], row[2]].find(v => typeof v === "string" && v.trim()) || "canvas.md";
      const body = row[4].startsWith("```") ? row[4] : "~~~~\n" + row[4] + "\n~~~~";
      files.set(row[0], "**Canvas: " + name + "**\n" + body);
    }
    const used = new Set();
    let text = answer.replace(/http:\/\/googleusercontent\.com\/immersive_entry_chip\/\d+/g, chip => {
      const id = cards.get(chip);
      if (!files.has(id)) return "*(canvas file, not saved)*";
      used.add(id);
      return files.get(id);
    });
    for (const [id, file] of files) if (!used.has(id)) text += (text ? "\n\n" : "") + file;
    return text;
  };
  const checkCursor = v => {
    check(v === null || v === undefined || (typeof v === "string" && v.length > 0));
    return v ?? null;
  };
  async function rpc(method, args) {
    const cur = checkIdentity();
    check(cur.SNlM0e);
    const url = new URL(path + "_/BardChatUi/data/batchexecute", location.origin);
    url.search = new URLSearchParams({
      rpcids: method,
      "source-path": "/app",
      rt: "c",
      _reqid: String(Math.floor(100000 + Math.random() * 900000)),
      bl: d.cfb2h,
      "f.sid": d.FdrFJe,
    });
    const timeoutOpt =
      typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
        ? { signal: AbortSignal.timeout(30000) }
        : {};
    const r = await fetch(url, {
      method: "POST",
      redirect: "error",
      ...timeoutOpt,
      headers: { "X-Same-Domain": "1" },
      body: new URLSearchParams({
        at: d.SNlM0e,
        "f.req": JSON.stringify([[[method, JSON.stringify(args), null, "generic"]]]),
      }),
    });
    check(r.ok);
    checkIdentity();
    for (const line of (await r.text()).split("\n")) {
      if (!line.startsWith("[[")) continue;
      const parsed = JSON.parse(line);
      check(Array.isArray(parsed));
      const entry = parsed.find(x => Array.isArray(x) && x[0] === "wrb.fr" && x[1] === method);
      if (entry) {
        check(typeof entry[2] === "string");
        return JSON.parse(entry[2]);
      }
    }
    throw Error("Missing Gemini response");
  }
  if (op === "memory") {
    let mc = null;
    const mvisited = new Set(),
      entries = new Map();
    do {
      const prev = JSON.stringify(mc);
      check(!mvisited.has(prev) && mvisited.size < 100);
      mvisited.add(prev);
      const page = await rpc("ZKcapf", mc === null ? [100] : [100, mc]);
      check(Array.isArray(page));
      if (page.length === 0) break;
      check(Array.isArray(page[0]));
      for (const row of page[0]) {
        check(Array.isArray(row) && typeof row[0] === "string" && row[0].length > 0 && typeof row[1] === "string");
        check(!entries.has(row[0]) || entries.get(row[0]) === row[1]);
        entries.set(row[0], row[1]);
      }
      check(page[1] === null || page[1] === undefined || typeof page[1] === "string");
      mc = typeof page[1] === "string" && page[1].length > 0 ? page[1] : null;
    } while (mc !== null);
    checkIdentity();
    const text = [...entries.entries()]
      .sort((a, b) => a[0].localeCompare(b[0]))
      .map(([mid, t]) => "[" + mid + "]\n" + t)
      .join("\n\n");
    return { op: "memory", version: 1, service: "gemini", account: key, entries: { saved_info: text } };
  }
  let emptyAnswers = 0,
    cursor = null;
  const visited = new Set(),
    rows = new Map();
  do {
    const previous = JSON.stringify(cursor);
    check(!visited.has(previous) && visited.size < 5000);
    visited.add(previous);
    if (op === "list") {
      const page = await rpc("MaZiqc", cursor === null ? [20] : [20, cursor]);
      check(Array.isArray(page) && page.length >= 3 && Array.isArray(page[2]));
      for (const row of page[2]) {
        check(
          Array.isArray(row) && typeof row[0] === "string" && row[0].startsWith("c_") && typeof row[1] === "string",
        );
        const at = toMs(row[5]);
        // row[5] is the last activity, so an unchanged chat need not be read again.
        rows.set(row[0], at === null ? { id: row[0], title: row[1] } : { id: row[0], title: row[1], at, revision: String(at) });
      }
      cursor = checkCursor(page[1]);
    } else {
      check(op === "read" && typeof id?.id === "string" && id.id.startsWith("c_"));
      const page = await rpc("hNvQHb", [id.id, 20, cursor, 1, [0], [4], null, 1]);
      check(Array.isArray(page?.[0]) && page.length >= 2);
      for (const turn of page[0]) {
        check(Array.isArray(turn));
        const pair = turn[0];
        const uid = Array.isArray(pair) ? pair[1] : pair;
        const parentPair = turn[1];
        const parentRid =
          Array.isArray(parentPair) && typeof parentPair[1] === "string" && parentPair[1].length > 0
            ? parentPair[1]
            : null;
        const at = toMs(turn[4]);
        const model =
          typeof turn[3]?.[21] === "string" && turn[3][21].trim()
            ? turn[3][21].trim()
            : typeof turn[3]?.[31] === "string" && turn[3][31].trim()
              ? turn[3][31].trim()
              : null;
        const user = turn[2]?.[0]?.[0];
        const candidates = turn[3] == null ? [] : Array.isArray(turn[3]?.[0]) ? turn[3][0] : null;
        check(
          typeof uid === "string" &&
            uid.length > 0 &&
            (turn[2] == null || typeof user === "string") &&
            candidates !== null,
        );
        const result = [];
        if (user) {
          const uMsg = { role: "user", text: user, id: uid + "/u", at };
          if (parentRid) uMsg.parent = parentRid + "/a";
          result.push(uMsg);
        }
        const baseParent = user ? uid + "/u" : parentRid ? parentRid + "/a" : null;
        const seenCandIds = new Set();
        for (let ci = 0; ci < candidates.length; ci++) {
          const candidate = candidates[ci];
          check(Array.isArray(candidate));
          const candId = typeof candidate[0] === "string" && candidate[0].length > 0 ? candidate[0] : null;
          const fileMeta = extractFileMeta(candidate);
          const empty = candidate.length >= 2 && typeof candidate[0] === "string" && candidate[1] === null;
          const canvas = Array.isArray(candidate[30]) && candidate[30].length > 0;
          if (empty && !fileMeta.length && !canvas) {
            emptyAnswers++;
            continue;
          }
          const raw = empty ? null : candidate?.[1]?.[0];
          check(raw === undefined || raw === null || typeof raw === "string");
          const answer = withCanvas(raw || "", candidate);
          const hasText = typeof answer === "string" && answer.length > 0;
          if (!hasText && !fileMeta.length) continue;
          let aid = ci === 0 ? uid + "/a" : uid + "/a/" + (candId || String(ci));
          let suffix = ci;
          while (seenCandIds.has(aid)) {
            aid = uid + "/a/" + String(suffix++);
          }
          seenCandIds.add(aid);
          const aMsg = { role: "assistant", text: hasText ? answer : "[Gemini attachment]", id: aid, at };
          if (baseParent) aMsg.parent = baseParent;
          if (model) aMsg.model = model;
          if (fileMeta.length) {
            aMsg.hasFile = true;
            aMsg.fileMeta = fileMeta;
          }
          result.push(aMsg);
        }
        check(!rows.has(uid));
        rows.set(uid, result);
      }
      cursor = checkCursor(page[1]);
    }
  } while (cursor !== null);
  checkIdentity();
  if (op === "list") return [...rows.values()];
  return {
    version: 1,
    service: "gemini",
    account: key,
    id: id.id,
    title: id.title,
    emptyAnswers,
    sourceCount: rows.size,
    messages: [...rows.values()].reverse().flat(),
    files: 0,
  };
}
