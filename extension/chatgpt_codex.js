// Runs in the selected ChatGPT tab for Codex Web tasks, sessions, environments, and instructions.
// Never export, log, or store session cookies or access tokens.
async function chatgpt_codex(operation, expected, id, envelope) {
  // chrome.scripting.executeScript loses thrown errors; hand them back as data.
  if (envelope)
    return chatgpt_codex(operation, expected, id).catch(e => ({
      __nbError: { name: e?.name, message: String(e?.message || e), status: e?.status, code: e?.code, retryAfterMs: e?.retryAfterMs },
    }));
  if (location.origin !== "https://chatgpt.com") throw Error("origin");
  const assert = (ok, msg = "Unrecognized Codex response") => {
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
    const err = Error(message || `Codex HTTP ${status}`);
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
    throw httpError(sessionRes.status, sessionRes.headers.get("retry-after"), "Codex session unavailable");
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
    if (!r.ok) {
      const e = httpError(r.status, r.headers.get("retry-after"));
      if (r.status === 404 || r.status === 405) e.code = "FEATURE_UNAVAILABLE";
      throw e;
    }
    assert(r.headers.get("content-type")?.includes("json"), "Expected JSON from Codex");
    return r.json();
  };

  // Verified live: /backend-api/wham/accounts/check returns {account_ordering, accounts, default_account_id}.
  const acctCheck = await get("/backend-api/wham/accounts/check");
  assert(acctCheck && Array.isArray(acctCheck.accounts), "Missing Codex account check array");
  const matchedAcct = sessionAccountId
    ? acctCheck.accounts.find(a => a && a.id === sessionAccountId && a.is_deactivated !== true)
    : null;
  const activeAccountId =
    (matchedAcct ? matchedAcct.id : "") ||
    (typeof acctCheck.default_account_id === "string" ? acctCheck.default_account_id : "") ||
    (Array.isArray(acctCheck.account_ordering) && typeof acctCheck.account_ordering[0] === "string"
      ? acctCheck.account_ordering[0]
      : "");
  assert(activeAccountId.length > 0, "Unable to determine Codex account ID");
  if (!baseHeaders["ChatGPT-Account-Id"]) baseHeaders["ChatGPT-Account-Id"] = activeAccountId;

  const userId = typeof session.user?.id === "string" ? session.user.id : "";
  const key = userId ? userId + "/" + activeAccountId : activeAccountId;
  const label = typeof session.user?.email === "string" ? session.user.email : "";

  if (operation === "identify") return key;
  const discovering = operation === "account-info";
  if (!discovering) assert(key === expected, "Account mismatch");

  const recheckAccount = async () => {
    const r2 = await fetch("/api/auth/session", {
      cache: "no-store",
      redirect: "error",
      ...timeoutOpt(),
    });
    if (!r2.ok) throw httpError(r2.status, r2.headers.get("retry-after"), "Codex session unavailable");
    assert(r2.headers.get("content-type")?.includes("json"), "Expected JSON from Codex session");
    const s2 = await r2.json();
    assert(typeof s2?.accessToken === "string" && s2.accessToken.length > 0, "Signed out");
    const u2 = typeof s2?.user?.id === "string" ? s2.user.id : "";
    const a2 = typeof s2?.account?.id === "string" ? s2.account.id : activeAccountId;
    const k2 = u2 ? u2 + "/" + a2 : a2;
    assert(k2 === key, "Account switched");
  };

  if (operation === "memory") {
    // Verified live: /backend-api/wham/environments and /backend-api/codex/environments return arrays.
    // Aggregate any environment-level instruction/setup fields into codex_instructions (empty string if none).
    const envs = await get("/backend-api/wham/environments", [404]);
    const codexEnvs = await get("/backend-api/codex/environments", [404]);
    if (envs?.__status === 404 && codexEnvs?.__status === 404) {
      const e = Error("Codex environments endpoint unavailable on this account (HTTP 404)");
      e.status = 404;
      e.code = "FEATURE_UNAVAILABLE";
      throw e;
    }
    const lines = [];
    const seen = new Set();
    const collect = list => {
      if (list?.__status === 404) return;
      assert(Array.isArray(list), "Unrecognized Codex environments schema");
      for (const env of list) {
        assert(env && typeof env === "object", "Invalid Codex environment entry");
        const name =
          typeof env.label === "string"
            ? env.label
            : typeof env.name === "string"
              ? env.name
              : typeof env.id === "string"
                ? env.id
                : "";
        for (const field of ["instructions", "agent_instructions", "environment_instructions"]) {
          const val = env[field];
          assert(
            val === undefined || val === null || typeof val === "string",
            "Invalid Codex environment instruction field",
          );
          if (typeof val === "string" && val.trim()) {
            const entry = (name ? `[${name}] ` : "") + `${field}: ${val.trim()}`;
            if (!seen.has(entry)) {
              seen.add(entry);
              lines.push(entry);
            }
          }
        }
      }
    };
    collect(envs);
    collect(codexEnvs);
    await recheckAccount();
    return {
      op: "memory",
      version: 1,
      service: "chatgpt_codex",
      account: key,
      codex_instructions: lines.join("\n\n"),
    };
  }

  if (discovering || operation === "list") {
    // Verified live: /backend-api/wham/tasks/list?limit=20&task_filter={current|archived|all} -> {cursor, items}
    // Note: task_filter=completed returns HTTP 400 and must not be used.
    const ids = new Map();
    // A task with an `updated_at` is read again only when it or its status changes.
    const remember = (tid, item) => {
      const revision = Number.isFinite(item.updated_at)
        ? JSON.stringify([item.updated_at, item.task_status_display ?? null])
        : "";
      const prior = ids.get(tid);
      ids.set(
        tid,
        revision && (prior === undefined || prior.revision === revision)
          ? { id: tid, title: typeof item.title === "string" ? item.title : "", revision }
          : tid,
      );
    };
    const paginate = async baseUrl => {
      let cursor = null;
      const seenCursors = new Set();
      let done = false;
      for (let pageNo = 0; pageNo < 5000; pageNo++) {
        const u = new URL(baseUrl, location.origin);
        u.searchParams.set("limit", "20");
        if (cursor) u.searchParams.set("cursor", cursor);
        const page = await get(u.toString());
        assert(page && Array.isArray(page.items), "Unrecognized Codex task list");
        for (const item of page.items) {
          const tid = typeof item?.id === "string" ? item.id : typeof item?.task_id === "string" ? item.task_id : "";
          assert(item && typeof item === "object" && tid.length > 0, "Invalid Codex task list item");
          remember(tid, item);
        }
        if (discovering && ids.size) return;
        const next = typeof page.cursor === "string" && page.cursor ? page.cursor : null;
        if (!next) {
          done = true;
          break;
        }
        assert(!seenCursors.has(next), "Codex cursor loop");
        assert(page.items.length > 0, "Empty Codex page with cursor");
        seenCursors.add(next);
        cursor = next;
      }
      assert(done, "Codex pagination limit exceeded");
    };

    for (const filter of ["current", "archived", "all"]) {
      await paginate(`/backend-api/wham/tasks/list?task_filter=${filter}`);
      if (discovering && ids.size) {
        await recheckAccount();
        return { id: key, label, hasContent: true };
      }
    }
    const codexTasks = await get("/backend-api/codex/tasks", [404]);
    if (codexTasks?.__status !== 404) {
      assert(codexTasks && Array.isArray(codexTasks.items), "Unrecognized legacy Codex task list");
      for (const item of codexTasks.items) {
        const tid = typeof item?.id === "string" ? item.id : typeof item?.task_id === "string" ? item.task_id : "";
        assert(item && typeof item === "object" && tid.length > 0, "Invalid legacy Codex task item");
        // The newer lists know more about a task they both have.
        if (!ids.has(tid)) remember(tid, item);
      }
    }
    await recheckAccount();
    if (discovering) return { id: key, label, hasContent: ids.size > 0 };
    return [...ids.values()];
  }

  assert(operation === "read" && typeof id === "string" && /^[A-Za-z0-9._:-]+$/.test(id), "Invalid Codex task id");
  // Fetch task detail from the verified wham namespace (falling back to codex namespace on 404).
  let task = await get(`/backend-api/wham/tasks/${encodeURIComponent(id)}`, [404]);
  if (task?.__status === 404) {
    task = await get(`/backend-api/codex/tasks/${encodeURIComponent(id)}`);
  }
  assert(task && typeof task === "object" && task.__status === undefined, "Codex task not found");
  assert(
    (task.id === undefined && task.task_id === undefined) || task.id === id || task.task_id === id,
    "Codex task id mismatch",
  );

  const title =
    typeof task.title === "string" ? task.title : typeof task.prompt === "string" ? task.prompt.slice(0, 120) : id;
  const rawTurns = Array.isArray(task.turns)
    ? task.turns
    : Array.isArray(task.messages)
      ? task.messages
      : Array.isArray(task.items)
        ? task.items
        : null;
  assert(rawTurns !== null, "Unrecognized Codex task detail schema");

  const messages = [];
  for (let i = 0; i < rawTurns.length; i++) {
    const t = rawTurns[i];
    assert(t && typeof t === "object", "Invalid Codex turn");
    const mid = typeof t.id === "string" && t.id ? t.id : `${id}#${i}`;
    const roleRaw =
      typeof t.role === "string" ? t.role.toLowerCase() : typeof t.type === "string" ? t.type.toLowerCase() : "";
    assert(["user", "human", "assistant", "model", "system", "tool"].includes(roleRaw), "Unknown Codex turn role");
    if (roleRaw === "system" || roleRaw === "tool") continue;
    const role = roleRaw === "user" || roleRaw === "human" ? "user" : "assistant";
    const textParts = [];
    assert(t.text === undefined || t.text === null || typeof t.text === "string", "Invalid Codex turn text");
    assert(
      t.content === undefined || t.content === null || typeof t.content === "string",
      "Invalid Codex turn content",
    );
    assert(
      t.output_items === undefined || t.output_items === null || Array.isArray(t.output_items),
      "Invalid Codex output_items",
    );
    if (typeof t.text === "string" && t.text) textParts.push(t.text);
    else if (typeof t.content === "string" && t.content) textParts.push(t.content);
    else if (Array.isArray(t.output_items)) {
      for (const item of t.output_items) {
        assert(item && typeof item === "object", "Invalid Codex output item");
        assert(
          item.text === undefined || item.text === null || typeof item.text === "string",
          "Invalid Codex output item text",
        );
        assert(
          item.message === undefined || item.message === null || typeof item.message === "string",
          "Invalid Codex output item message",
        );
        if (typeof item.text === "string" && item.text) textParts.push(item.text);
        if (typeof item.message === "string" && item.message) textParts.push(item.message);
      }
    }
    const text = textParts.join("\n");
    if (!text) continue;
    const rawTime = t.created_at ?? t.timestamp ?? task.created_at;
    const at =
      typeof rawTime === "number"
        ? rawTime < 1e12
          ? Math.round(rawTime * 1000)
          : Math.round(rawTime)
        : Date.parse(String(rawTime || ""));
    assert(Number.isFinite(at) && at >= 0, "Invalid Codex turn timestamp");
    messages.push({
      id: mid,
      parent: typeof t.parent_id === "string" ? t.parent_id : null,
      role,
      at,
      text,
    });
  }
  await recheckAccount();
  return {
    version: 1,
    service: "chatgpt_codex",
    account: key,
    id,
    title,
    sourceCount: rawTurns.length,
    messages,
    refs: [],
    files: 0,
  };
}
