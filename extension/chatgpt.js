// Only the selected authenticated ChatGPT account. No session values leave this function.
async function chatgpt(op, expected, id, envelope) {
  // chrome.scripting.executeScript loses thrown errors; hand them back as data.
  if (envelope)
    return chatgpt(op, expected, id).catch(e => ({
      __nbError: { name: e?.name, message: String(e?.message || e), status: e?.status, code: e?.code, retryAfterMs: e?.retryAfterMs },
    }));
  const check = (v, reason) => {
    if (!v) throw Error(reason ? "Unrecognized ChatGPT response: " + reason : "Unrecognized ChatGPT response");
  };
  check(location.origin === "https://chatgpt.com", "origin");
  const CHUNK = 4 * 1024 * 1024;
  const FETCH_TIMEOUT_MS = 30000;
  const SESSION_CACHE_TTL_MS = 15000;
  const transfers = (window.__notebooksTransfers ??= Object.create(null));
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const isTransientStatus = st => st === 429 || st === 500 || st === 502 || st === 503 || st === 504;
  const isTransientErr = e =>
    e?.name === "AbortError" ||
    e?.name === "TimeoutError" ||
    e?.name === "TypeError" ||
    /timed out|network|fetch/i.test(String(e?.message || e));
  async function fetchWithRetry(url, opts, label, retries = 2) {
    for (let attempt = 0; ; attempt++) {
      try {
        const r = await fetch(url, { ...opts, signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) });
        if (isTransientStatus(r.status) && attempt < retries) {
          const ra = Number(r.headers.get("retry-after"));
          const wait = Number.isFinite(ra) && ra > 0 && ra <= 10 ? ra * 1000 : 800 * Math.pow(2, attempt);
          await sleep(wait);
          continue;
        }
        return r;
      } catch (e) {
        if (!isTransientErr(e) || attempt >= retries)
          throw Error("ChatGPT fetch failed (" + label + "): " + (e?.message || String(e)));
        await sleep(800 * Math.pow(2, attempt));
      }
    }
  }
  const encode = blob =>
    new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onerror = reject;
      reader.onload = () => resolve(reader.result.split(",")[1]);
      reader.readAsDataURL(blob);
    });
  if (op === "file-chunk") {
    const tkey = "chatgpt:" + id.transfer;
    const pending = transfers[tkey];
    check(
      pending &&
        pending.token === id.transfer &&
        pending.meta.account === expected &&
        pending.meta.service === "chatgpt" &&
        Number.isSafeInteger(id.offset) &&
        id.offset >= 0 &&
        id.offset % CHUNK === 0 &&
        id.offset < pending.meta.size,
      "file-chunk-state",
    );
    const end = Math.min(id.offset + CHUNK, pending.meta.size);
    let result;
    if (pending.meta.ranged === true) {
      const u = new URL(pending.url);
      check(u.origin === location.origin && u.pathname === "/backend-api/estuary/content", "file-chunk-url");
      const r = await fetchWithRetry(
        u,
        { headers: { Range: "bytes=" + id.offset + "-" + (end - 1) }, redirect: "error", cache: "no-store" },
        "file-chunk",
      );
      check(
        r.status === 206 &&
          r.headers.get("content-range") === "bytes " + id.offset + "-" + (end - 1) + "/" + pending.meta.size,
        "file-chunk-range-status:" + r.status,
      );
      const tag = r.headers.get("etag");
      check(typeof tag === "string" && !tag.startsWith("W/"), "file-chunk-etag");
      if (id.offset === 0) pending.tag = tag;
      else check(tag === pending.tag, "file-chunk-etag-changed");
      const blob = await r.blob();
      check(blob.size === end - id.offset, "file-chunk-size");
      const chunkSha = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", await blob.arrayBuffer())), b =>
        b.toString(16).padStart(2, "0"),
      ).join("");
      const { ranged, chunked, transfer, ...meta } = pending.meta;
      result = { ...meta, op: "file-range", offset: id.offset, chunkSha, data: await encode(blob) };
    } else {
      result = {
        ...pending.meta,
        op: "file-chunk",
        offset: id.offset,
        data: await encode(pending.blob.slice(id.offset, end)),
      };
    }
    if (end === pending.meta.size) delete transfers[tkey];
    return result;
  }
  const fetchSession = async () => {
    const r = await fetchWithRetry("/api/auth/session", { cache: "no-store", redirect: "error" }, "session");
    check(r.ok, "session-http:" + r.status);
    const s = await r.json();
    check(
      typeof s.accessToken === "string" &&
        s.accessToken.length > 0 &&
        typeof s.account?.id === "string" &&
        s.account.id.length > 0 &&
        typeof s.user?.id === "string",
      "session-shape",
    );
    return s;
  };
  const freshAuthOp = op === "account-info" || op === "list" || op === "memory";
  const cache = window.__notebooksChatgptAuth;
  const cacheValid =
    !freshAuthOp &&
    cache &&
    Date.now() - cache.at < SESSION_CACHE_TTL_MS &&
    (op === "identify" || cache.accountId === expected);
  const makeHeaders = (tok, acct) => ({ Authorization: "Bearer " + tok, "chatgpt-account-id": acct });
  async function getRaw(path, hdrs) {
    const u = new URL(path, location.origin);
    check(u.origin === location.origin && u.pathname.startsWith("/backend-api/"), "api-path");
    return fetchWithRetry(
      u,
      { headers: hdrs, cache: "no-store", redirect: "error" },
      "api:" + u.pathname.split("/").slice(0, 4).join("/"),
    );
  }
  async function verifyAccount(tok, acct) {
    const r = await getRaw("/backend-api/accounts/check/v4-2023-04-27", makeHeaders(tok, acct));
    check(
      r.ok && r.headers.get("content-type")?.includes("json"),
      "api-http:" + r.status + ":/backend-api/accounts/check",
    );
    const accounts = await r.json();
    check(
      Object.values(accounts.accounts || {}).some(
        a => a.account?.account_id === acct && a.account.is_deactivated === false,
      ),
      "account-inactive",
    );
  }
  async function refreshAuth() {
    const ns = await fetchSession();
    const nk = ns.account.id;
    await verifyAccount(ns.accessToken, nk);
    window.__notebooksChatgptAuth = {
      accessToken: ns.accessToken,
      accountId: nk,
      userId: ns.user.id,
      email: typeof ns.user.email === "string" ? ns.user.email : "",
      at: Date.now(),
    };
    return window.__notebooksChatgptAuth;
  }
  let auth = cacheValid ? cache : await refreshAuth();
  const { accountId: key, userId, email } = auth;
  let headers = makeHeaders(auth.accessToken, key);
  async function get(path) {
    let r = await getRaw(path, headers);
    if (r.status === 401 && cacheValid) {
      delete window.__notebooksChatgptAuth;
      auth = await refreshAuth();
      check(auth.accountId === expected && auth.userId === userId, "session-changed");
      headers = makeHeaders(auth.accessToken, auth.accountId);
      r = await getRaw(path, headers);
    }
    const u = new URL(path, location.origin);
    check(
      r.ok && r.headers.get("content-type")?.includes("json"),
      "api-http:" + r.status + ":" + u.pathname.split("/").slice(0, 4).join("/"),
    );
    return r.json();
  }
  if (op === "identify") return key;
  if (op === "account-info") return { id: key, label: email };
  check(expected === key, "account-mismatch");
  const validId = x => typeof x === "string" && /^[A-Za-z0-9_-]{1,180}$/.test(x);
  const validate = async () => {
    const current = await fetchSession();
    check(current.account.id === key && current.user.id === userId, "session-changed");
  };
  if (op === "memory") {
    const mem = await get("/backend-api/memories?include_memory_entries=true");
    check(Array.isArray(mem.memories), "memory-array");
    const saved = mem.memories
      .filter(m => m && typeof m.id === "string" && typeof m.content === "string" && m.status !== "deleted")
      .sort((a, b) => a.id.localeCompare(b.id))
      .map(m => ({
        id: m.id,
        status: typeof m.status === "string" ? m.status : null,
        content: m.content,
        updated_at: m.updated_at ?? m.last_updated ?? null,
      }));
    const savedText = saved
      .map(
        m =>
          "[" + m.id + (m.status ? " " + m.status : "") + (m.updated_at ? " " + m.updated_at : "") + "]\n" + m.content,
      )
      .join("\n\n");
    const ci = await get("/backend-api/user_system_messages");
    check(typeof ci.about_user_message === "string" && typeof ci.about_model_message === "string", "memory-ci-shape");
    const ciLines = [];
    for (const [k, label] of [
      ["name_user_message", "Name"],
      ["role_user_message", "Role"],
      ["about_user_message", "About user"],
      ["about_model_message", "About model"],
      ["traits_model_message", "Traits"],
      ["other_user_message", "Other"],
      ["personality_type_selection", "Personality"],
    ]) {
      if (typeof ci[k] === "string" && ci[k].trim()) ciLines.push(label + ": " + ci[k]);
    }
    const ciText = ciLines.length ? "Enabled: " + String(Boolean(ci.enabled)) + "\n" + ciLines.join("\n\n") : "";
    // The "memory summary" of the settings page arrives as server-sent events. It is
    // an extra: without it the key is left out, so the stored copy is not replaced.
    let summaryText = "";
    try {
      const r = await fetch("/backend-api/memories/about_you/summary/stream?source=personalization-setting", {
        method: "POST",
        headers: { ...headers, accept: "text/event-stream" },
        redirect: "error",
        cache: "no-store",
        signal: AbortSignal.timeout(120000),
      });
      const single = [];
      let done = null;
      for (const event of r.ok ? (await r.text()).split(/\r?\n\r?\n/) : []) {
        const name = /^event:\s*(.+)$/m.exec(event)?.[1]?.trim();
        const data = event.split(/\r?\n/).filter(l => l.startsWith("data:")).map(l => l.slice(5).trimStart());
        if (name !== "done" && name !== "section") continue;
        const json = JSON.parse(data.join("\n"));
        if (name === "done" && Array.isArray(json.sections)) done = json.sections;
        else if (json.section) single.push(json.section);
      }
      summaryText = (done ?? single)
        .filter(s => typeof s?.title === "string" && typeof s.description === "string" && s.description.trim())
        .map(s => "## " + s.title + "\n\n" + s.description)
        .join("\n\n");
    } catch {}
    await validate();
    return {
      op: "memory",
      version: 1,
      service: "chatgpt",
      account: key,
      entries: {
        saved_memory: savedText,
        custom_instructions: ciText,
        ...(summaryText ? { memory_summary: summaryText } : {}),
      },
    };
  }
  if (op === "list") {
    const ids = new Map();
    function remember(cid, updated, title) {
      const revision = typeof updated === "string" || Number.isFinite(updated) ? String(updated) : "";
      const prior = ids.get(cid);
      // Conflicting list snapshots require an authoritative detail read.
      ids.set(cid, revision && (!prior || prior.revision === revision)
        ? { id: cid, title: typeof title === "string" ? title : "", revision }
        : cid);
    }
    function add(items) {
      check(Array.isArray(items), "list-items");
      for (const item of items) {
        check(validId(item.id), "list-item-id");
        remember(item.id, item.update_time, item.title);
      }
    }
    // What the archive already lists, handed in as `id` to stop at the unchanged part.
    const known = new Map((Array.isArray(id) ? id : []).map(k => [k.id, k]));
    let stopped = false;
    const time = v => (typeof v === "number" ? v : Date.parse(v));
    // A page that is verifiably newest-first and wholly imported as it is.
    const settled = items =>
      items.length > 0 &&
      items.every((item, i) => {
        const prior = known.get(item.id);
        return (
          prior?.done === true &&
          prior.revision === String(item.update_time) &&
          (i === 0 || time(items[i - 1].update_time) >= time(item.update_time))
        );
      });
    for (const archived of [false, true]) {
      let offset = 0,
        total;
      do {
        const j = await get(
          "/backend-api/conversations?offset=" + offset + "&limit=100&order=updated&is_archived=" + archived,
        );
        check(
          j.offset === offset && Number.isSafeInteger(j.total) && j.total >= 0 && Array.isArray(j.items),
          "list-page-shape:" + archived,
        );
        total = j.total;
        add(j.items);
        offset += j.items.length;
        check(offset <= total && offset <= 100000 && (offset === total || j.items.length > 0), "list-offset-bound");
        if (offset < total && settled(j.items)) {
          stopped = true;
          break;
        }
      } while (offset < total);
    }
    // Pinned ("starred") chats are listed only when asked for. The short list is
    // always read whole.
    for (let offset = 0, more = true; more; ) {
      const j = await get(
        "/backend-api/conversations?offset=" + offset + "&limit=100&order=updated&is_archived=false&is_starred=true",
      );
      add(j.items);
      offset += j.items.length;
      more = j.items.length > 0 && Number.isSafeInteger(j.total) && offset < j.total && offset <= 100000;
    }
    let cursor = null;
    const cursors = new Set(),
      projects = new Set();
    do {
      const j = await get(
        "/backend-api/gizmos/snorlax/sidebar?conversations_per_gizmo=0" +
          (cursor === null ? "" : "&cursor=" + encodeURIComponent(cursor)),
      );
      check(Array.isArray(j.items) && "cursor" in j, "project-list-shape");
      for (const x of j.items) {
        check(validId(x.gizmo?.gizmo?.id), "project-id");
        projects.add(x.gizmo.gizmo.id);
      }
      cursor = j.cursor;
      check(
        cursor === null || (["string", "number"].includes(typeof cursor) && !cursors.has(String(cursor))),
        "project-cursor",
      );
      cursors.add(String(cursor));
    } while (cursor !== null);
    for (const project of projects) {
      let c = 0;
      const seen = new Set();
      do {
        const j = await get(
          "/backend-api/gizmos/" + project + "/conversations?limit=28&cursor=" + encodeURIComponent(c),
        );
        check("cursor" in j, "project-conv-cursor");
        add(j.items);
        seen.add(String(c));
        c = j.cursor;
        check(
          c === null || (["string", "number"].includes(typeof c) && !seen.has(String(c))),
          "project-conv-cursor-loop",
        );
      } while (c !== null);
    }
    await validate();
    if (stopped) {
      for (const k of known.values()) {
        if (!ids.has(k.id)) ids.set(k.id, k.revision ? { id: k.id, title: k.title, revision: k.revision } : k.id);
      }
    }
    return [...ids.values()];
  }
  if (op === "file") {
    const f = id;
    check(
      validId(f.id) && validId(f.cid) && typeof f.name === "string" && Number.isSafeInteger(f.size) && f.size >= 0,
      "file-req-shape",
    );
    const prior = Object.values(transfers).find(
      t =>
        t?.meta?.service === "chatgpt" &&
        t?.meta?.ranged === true &&
        typeof t.tag === "string" &&
        !t.tag.startsWith("W/") &&
        t.meta.account === key &&
        t.meta.id === f.cid &&
        t.meta.source_id === f.id &&
        t.meta.mid === f.mid &&
        t.meta.name === f.name &&
        t.meta.at === f.at &&
        t.meta.size === f.size,
    );
    if (prior) {
      await validate();
      return { ...prior.meta, resumable: true };
    }
    const j = await get("/backend-api/files/download/" + f.id + "?download_intent=false&inline=true");
    check(j.status === "success" && typeof j.download_url === "string", "file-download-meta");
    const u = new URL(j.download_url, location.origin);
    check(u.origin === location.origin && u.pathname === "/backend-api/estuary/content", "file-download-url");
    const base = {
      version: 1,
      op: "file",
      service: "chatgpt",
      account: key,
      id: f.cid,
      mid: f.mid,
      name: f.name,
      at: f.at,
      size: f.size,
    };
    if (f.size > CHUNK) {
      await validate();
      const token = crypto.randomUUID(),
        meta = { ...base, source_id: f.id, ranged: true, chunked: true, transfer: token };
      transfers["chatgpt:" + token] = { token, url: u.href, meta };
      return meta;
    }
    const r = await fetchWithRetry(u, { redirect: "error", cache: "no-store" }, "file:" + f.id);
    check(r.ok, "file-http:" + r.status);
    const blob = await r.blob();
    check(blob.size === f.size, "file-size");
    if (!cacheValid) await validate();
    const sha = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", await blob.arrayBuffer())), b =>
      b.toString(16).padStart(2, "0"),
    ).join("");
    return { ...base, sha, data: await encode(blob) };
  }
  check(op === "read" && validId(id), "read-op");
  const detail = await get("/backend-api/conversation/" + id);
  check(detail.conversation_id === id && detail.mapping && typeof detail.title === "string", "read-detail-shape:" + id);
  // ChatGPT marks citations, names and links in its text as
  // U+E200 type U+E202 argument ... U+E201; metadata.content_references holds the
  // addresses behind each marker.
  const isUrl = u => typeof u === "string" && /^https?:\/\/[^<>\s]+$/i.test(u);
  const link = (label, url) =>
    "[" + String(label || url.split("/")[2]).replace(/[[\]]/g, "") + "](<" + url + ">)";
  const readable = (text, references) => {
    const known = new Map(),
      footnotes = new Map();
    for (const ref of Array.isArray(references) ? references : []) {
      const found = new Map();
      for (const item of [ref, ...[ref?.items, ref?.sources, ref?.fallback_items].flatMap(v => (Array.isArray(v) ? v : []))])
        if (isUrl(item?.url)) found.set(item.url, item.attribution || item.title);
      if (ref?.type === "sources_footnote") {
        for (const [url, label] of found) footnotes.set(url, label);
      } else if (ref?.matched_text?.includes("\uE200") && found.size) {
        known.set(ref.matched_text, [...found].map(([url, label]) => link(label, url)).join(", "));
      }
    }
    let out = text.replace(
      /\uE200([^\uE200-\uE202]*)((?:\uE202[^\uE200-\uE202]*)*)\uE201/g,
      (marker, kind, rest) => {
        if (known.has(marker)) return known.get(marker);
        const args = rest.split("\uE202").slice(1);
        if (kind === "entity") {
          try {
            const name = JSON.parse(args[0])[1];
            if (typeof name === "string") return name;
          } catch {}
        }
        if (kind === "url" && isUrl(args[1])) return link(args[0], args[1]);
        // Only internal result numbers are left in these.
        if (["cite", "filecite", "i", "navlist", "image_group"].includes(kind)) return "";
        return args.join(" ");
      },
    );
    if (footnotes.size)
      out += "\n\nSources:\n" + [...footnotes].map(([url, label]) => "- " + link(label, url)).join("\n");
    return out;
  };
  const messages = [],
    refs = [];
  let rawMsgNodes = 0;
  for (const [nid, node] of Object.entries(detail.mapping)) {
    check(node.id === nid && Array.isArray(node.children) && "parent" in node, "node-shape:" + id);
    const m = node.message;
    if (!m) continue;
    rawMsgNodes++;
    const role = m.author?.role,
      kind = m.content?.content_type;
    if (
      ["system", "developer", "tool"].includes(role) ||
      m.metadata?.is_visually_hidden_from_conversation === true ||
      ["analysis", "confidence", "justify", "internal", "hidden"].includes(m.channel) ||
      ["thoughts", "reasoning_recap"].includes(kind) ||
      (m.recipient != null && m.recipient !== "all")
    )
      continue;
    check(
      ["user", "assistant"].includes(role) && validId(m.id) && m.id === nid,
      "msg-role-or-id:" + id + ":" + String(role),
    );
    const a = m.metadata?.attachments ?? [];
    check(Array.isArray(a), "msg-attachments:" + id);
    check(
      ["text", "multimodal_text"].includes(kind) && Array.isArray(m.content.parts),
      "msg-content-kind:" + id + ":" + String(kind),
    );
    const parts = [];
    for (const p of m.content.parts) {
      if (typeof p === "string") parts.push(p);
      else if (kind === "multimodal_text" && p?.content_type === "audio_transcription" && typeof p.text === "string") {
        if (p.text.length) parts.push(p.text);
      } else if (kind === "multimodal_text" && p?.content_type === "real_time_user_audio_video_asset_pointer") {
        check(
          (p.audio_asset_pointer == null || typeof p.audio_asset_pointer === "object") &&
            (p.frames_asset_pointers == null || Array.isArray(p.frames_asset_pointers)),
          "msg-realtime-av:" + id,
        );
      } else {
        check(
          kind === "multimodal_text" &&
            ["image_asset_pointer", "audio_asset_pointer"].includes(p?.content_type) &&
            typeof p.asset_pointer === "string" &&
            a.some(f => p.asset_pointer.endsWith(f.id)),
          "msg-part:" + id + ":" + String(kind) + ":" + String(p?.content_type),
        );
      }
    }
    const at = m.create_time === null ? null : Math.floor(m.create_time * 1000);
    check(at === null || (Number.isSafeInteger(at) && at >= 0), "msg-time:" + id);
    for (const f of a) {
      check(
        validId(f.id) &&
          typeof f.name === "string" &&
          f.name.length > 0 &&
          Number.isSafeInteger(f.size) &&
          f.size >= 0 &&
          at !== null,
        "msg-attachment-meta:" + id,
      );
      refs.push({ id: f.id, cid: id, mid: m.id, name: f.name, size: f.size, at });
    }
    const text = readable(parts.join("\n"), m.metadata?.content_references);
    if (text.length || a.length)
      messages.push({
        id: m.id,
        parent: node.parent,
        role,
        at,
        text,
        hasFile: a.length > 0,
        model: typeof m.metadata?.model_slug === "string" ? m.metadata.model_slug : null,
        effort: typeof m.metadata?.thinking_effort === "string" ? m.metadata.thinking_effort : null,
      });
  }
  // Preserve tree order (parent -> children) and fill null timestamps from neighbors for a transitive sort.
  const order = new Map();
  let ord = 0;
  const roots = Object.values(detail.mapping).filter(n => n.parent == null || !(n.parent in detail.mapping));
  const stack = [...roots].reverse();
  while (stack.length) {
    const node = stack.pop();
    if (!node || order.has(node.id)) continue;
    order.set(node.id, ord++);
    for (let i = node.children.length - 1; i >= 0; i--) {
      const child = detail.mapping[node.children[i]];
      if (child && !order.has(child.id)) stack.push(child);
    }
  }
  const idxOf = id => order.get(id) ?? Number.MAX_SAFE_INTEGER;
  messages.sort((a, b) => idxOf(a.id) - idxOf(b.id));
  const sortAt = messages.map(m => m.at);
  let prevAt = null;
  for (let i = 0; i < sortAt.length; i++) {
    if (sortAt[i] !== null) prevAt = sortAt[i];
    else if (prevAt !== null) sortAt[i] = prevAt;
  }
  let nextAt = null;
  for (let i = sortAt.length - 1; i >= 0; i--) {
    if (sortAt[i] !== null) nextAt = sortAt[i];
    else if (nextAt !== null) sortAt[i] = nextAt;
  }
  const decorated = messages.map((m, i) => ({ m, at: sortAt[i] ?? 0, idx: i }));
  decorated.sort((a, b) => (a.at !== b.at ? a.at - b.at : a.idx - b.idx));
  messages.splice(0, messages.length, ...decorated.map(d => d.m));
  if (!cacheValid) await validate();
  const sourceCount =
    messages.length === 0 && refs.length === 0 && rawMsgNodes === 0 ? 0 : Object.keys(detail.mapping).length;
  return {
    version: 1,
    service: "chatgpt",
    account: key,
    id,
    title: detail.title,
    sourceCount,
    messages,
    refs,
    files: refs.length,
  };
}
