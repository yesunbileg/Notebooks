// Runs in the selected ChatGPT tab for Dots chats, account identity, and Dot instructions.
// Never export, log, or store session cookies or access tokens.
// Fails closed cleanly when the Dots endpoint is not enabled on the current account (404).
async function chatgpt_dots(operation, expected, id, envelope) {
  // chrome.scripting.executeScript loses thrown errors; hand them back as data.
  if (envelope)
    return chatgpt_dots(operation, expected, id).catch(e => ({
      __nbError: { name: e?.name, message: String(e?.message || e), status: e?.status, code: e?.code, retryAfterMs: e?.retryAfterMs },
    }));
  if (location.origin !== "https://chatgpt.com") throw Error("origin");
  const assert = (ok, msg = "Unrecognized ChatGPT Dots response") => {
    if (!ok) throw Error(msg);
  };
  const parseRetryAfter = header => {
    if (!header) return 0;
    const secs = Number(header);
    if (Number.isFinite(secs) && secs >= 0) return Math.ceil(secs * 1000);
    const ms = Date.parse(header) - Date.now();
    return Number.isFinite(ms) && ms > 0 ? ms : 0;
  };
  const httpError = (status, retryAfter, message) => {
    const err = Error(message || `ChatGPT Dots HTTP ${status}`);
    err.status = status;
    const retryAfterMs = parseRetryAfter(retryAfter);
    if (retryAfterMs > 0) err.retryAfterMs = retryAfterMs;
    if (status === 429) err.code = "RATE_LIMIT";
    return err;
  };

  const FETCH_TIMEOUT_MS = 30000;
  const timeoutOpt = () =>
    typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
      ? { signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) }
      : {};
  const sessionRes = await fetch("/api/auth/session", {
    cache: "no-store",
    redirect: "error",
    ...timeoutOpt(),
  });
  if (!sessionRes.ok)
    throw httpError(sessionRes.status, sessionRes.headers.get("retry-after"), "ChatGPT session unavailable");
  const session = await sessionRes.json();
  assert(typeof session?.accessToken === "string" && session.accessToken.length > 0, "Signed out");

  // Keep auth headers strictly in local function scope. Never return or log them.
  const baseHeaders = { Authorization: "Bearer " + session.accessToken };
  const sessionAccountId = typeof session.account?.id === "string" ? session.account.id : "";
  if (sessionAccountId) baseHeaders["ChatGPT-Account-Id"] = sessionAccountId;

  const get = async (url, allowStatuses = []) => {
    const r = await fetch(url, {
      headers: baseHeaders,
      cache: "no-store",
      redirect: "error",
      ...timeoutOpt(),
    });
    if (allowStatuses.includes(r.status)) return { __status: r.status };
    if (!r.ok) throw httpError(r.status, r.headers.get("retry-after"));
    assert(r.headers.get("content-type")?.includes("json"), "Expected JSON from ChatGPT Dots");
    return r.json();
  };

  // Verified live: /backend-api/accounts/check/v4-2023-04-27 and /backend-api/me return 200.
  const acctCheck = await get("/backend-api/accounts/check/v4-2023-04-27");
  assert(
    acctCheck && typeof acctCheck.accounts === "object" && acctCheck.accounts !== null,
    "Missing ChatGPT account check",
  );
  const activeAccountId =
    (sessionAccountId && acctCheck.accounts[sessionAccountId] ? sessionAccountId : "") ||
    (Array.isArray(acctCheck.account_ordering) && typeof acctCheck.account_ordering[0] === "string"
      ? acctCheck.account_ordering[0]
      : "");
  assert(activeAccountId.length > 0, "Unable to determine ChatGPT Dots account ID");
  if (!baseHeaders["ChatGPT-Account-Id"]) baseHeaders["ChatGPT-Account-Id"] = activeAccountId;

  const userId = typeof session.user?.id === "string" ? session.user.id : "";
  const key = userId ? userId + "/" + activeAccountId : activeAccountId;
  const label = typeof session.user?.email === "string" ? session.user.email : "";

  if (operation === "identify") return key;
  if (operation === "account-info") {
    // Offered only where the Dots endpoint exists and lists something.
    const probe = await get("/backend-api/dots?limit=1", [404, 405]);
    const found = Array.isArray(probe) ? probe : probe?.items;
    return { id: key, label, hasContent: Array.isArray(found) && found.length > 0 };
  }
  assert(key === expected, "Account mismatch");

  const recheckAccount = async () => {
    const r2 = await fetch("/api/auth/session", {
      cache: "no-store",
      redirect: "error",
      ...timeoutOpt(),
    });
    if (!r2.ok) throw httpError(r2.status, r2.headers.get("retry-after"), "ChatGPT session unavailable");
    assert(r2.headers.get("content-type")?.includes("json"), "Expected JSON from ChatGPT session");
    const s2 = await r2.json();
    assert(typeof s2?.accessToken === "string" && s2.accessToken.length > 0, "Signed out");
    const u2 = typeof s2?.user?.id === "string" ? s2.user.id : "";
    const a2 = typeof s2?.account?.id === "string" ? s2.account.id : activeAccountId;
    const k2 = u2 ? u2 + "/" + a2 : a2;
    assert(k2 === key, "Account switched");
  };

  // Live probe on 2026-12-28 returned 404 on /backend-api/dots for this account.
  // Fail closed with a clear error rather than misclassifying regular ChatGPT chats as Dots.
  const requireDotsEndpoint = async path => {
    const res = await get(path, [404, 405]);
    if (res?.__status === 404 || res?.__status === 405) {
      const e = Error("ChatGPT Dots endpoint unavailable on this account (HTTP " + res.__status + ")");
      e.status = res.__status;
      e.code = "FEATURE_UNAVAILABLE";
      throw e;
    }
    return res;
  };

  if (operation === "memory") {
    const dots = await requireDotsEndpoint("/backend-api/dots");
    const items = Array.isArray(dots) ? dots : Array.isArray(dots.items) ? dots.items : null;
    assert(items !== null, "Unrecognized Dots payload");
    const blocks = [];
    for (const d of items) {
      assert(d && typeof d === "object", "Invalid Dot entry");
      assert(
        d.instructions === undefined || d.instructions === null || typeof d.instructions === "string",
        "Invalid Dot instructions",
      );
      const name = typeof d.name === "string" ? d.name : typeof d.id === "string" ? d.id : "Dot";
      const inst = typeof d.instructions === "string" ? d.instructions.trim() : "";
      if (inst) blocks.push(`Dot: ${name}\n${inst}`);
    }
    await recheckAccount();
    return {
      op: "memory",
      version: 1,
      service: "chatgpt_dots",
      account: key,
      dot_instructions: blocks.join("\n\n"),
    };
  }

  if (operation === "list") {
    const ids = new Map();
    let cursor = null;
    const seenCursors = new Set();
    let done = false;
    for (let pageNo = 0; pageNo < 5000; pageNo++) {
      const u = new URL("/backend-api/dots", location.origin);
      u.searchParams.set("limit", "30");
      if (cursor) u.searchParams.set("cursor", cursor);
      const page = await requireDotsEndpoint(u.toString());
      const items = Array.isArray(page) ? page : Array.isArray(page.items) ? page.items : null;
      assert(items !== null, "Unrecognized Dots list");
      for (const item of items) {
        assert(item && typeof item.id === "string" && item.id.length > 0, "Invalid Dot list item");
        // Without a change time in the list, the Dot is read again every sync.
        const changed = item.updated_at ?? item.update_time ?? item.last_message_at;
        const title = item.title ?? item.name;
        ids.set(
          item.id,
          typeof changed === "string" || Number.isFinite(changed)
            ? { id: item.id, title: typeof title === "string" ? title : "", revision: String(changed) }
            : item.id,
        );
      }
      const next = !Array.isArray(page) && typeof page.cursor === "string" && page.cursor ? page.cursor : null;
      if (!next) {
        done = true;
        break;
      }
      assert(!seenCursors.has(next), "ChatGPT Dots cursor loop");
      assert(items.length > 0, "Empty ChatGPT Dots page with cursor");
      seenCursors.add(next);
      cursor = next;
    }
    assert(done, "ChatGPT Dots pagination limit exceeded");
    await recheckAccount();
    return [...ids.values()];
  }

  assert(operation === "read" && typeof id === "string" && /^[A-Za-z0-9._:-]+$/.test(id), "Invalid Dot id");
  const dot = await requireDotsEndpoint(`/backend-api/dots/${encodeURIComponent(id)}`);
  assert(dot && typeof dot === "object" && Array.isArray(dot.messages), "Unrecognized Dot conversation schema");
  assert(dot.id === undefined || dot.id === id, "Dot conversation id mismatch");
  const title = typeof dot.title === "string" ? dot.title : typeof dot.name === "string" ? dot.name : id;
  const messages = [];
  for (let i = 0; i < dot.messages.length; i++) {
    const m = dot.messages[i];
    assert(m && typeof m === "object", "Invalid Dot message");
    const mid = typeof m.id === "string" && m.id ? m.id : `${id}#${i}`;
    assert(typeof m.role === "string" && m.role.length > 0, "Invalid Dot message role");
    const roleRaw = m.role.toLowerCase();
    assert(["user", "human", "assistant", "model", "system", "tool"].includes(roleRaw), "Unknown Dot message role");
    if (roleRaw === "system" || roleRaw === "tool") continue;
    const role = roleRaw === "user" || roleRaw === "human" ? "user" : "assistant";
    assert(m.text === undefined || m.text === null || typeof m.text === "string", "Invalid Dot message text");
    assert(
      m.content === undefined || m.content === null || typeof m.content === "string",
      "Invalid Dot message content",
    );
    const text = typeof m.text === "string" ? m.text : typeof m.content === "string" ? m.content : "";
    if (!text) continue;
    const rawTime = m.created_at ?? m.timestamp;
    const at =
      typeof rawTime === "number"
        ? rawTime < 1e12
          ? Math.round(rawTime * 1000)
          : Math.round(rawTime)
        : Date.parse(String(rawTime || ""));
    assert(Number.isFinite(at) && at >= 0, "Invalid Dot message timestamp");
    messages.push({
      id: mid,
      parent: typeof m.parent_id === "string" ? m.parent_id : null,
      role,
      at,
      text,
    });
  }
  await recheckAccount();
  return {
    version: 1,
    service: "chatgpt_dots",
    account: key,
    id,
    title,
    sourceCount: dot.messages.length,
    messages,
    refs: [],
    files: 0,
  };
}
