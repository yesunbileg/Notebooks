// Runs in the selected Claude tab for Duet conversations, memory, instructions, and files.
// Shares the exact account.uuid/org identity with claude.js so Rust deduplicates shared memory.
async function claude_duet(operation, expected, id, envelope) {
  // chrome.scripting.executeScript loses thrown errors; hand them back as data.
  if (envelope)
    return claude_duet(operation, expected, id).catch(e => ({
      __nbError: { name: e?.name, message: String(e?.message || e), status: e?.status, code: e?.code, retryAfterMs: e?.retryAfterMs },
    }));
  if (location.origin !== "https://claude.ai") throw Error("origin");
  const assert = (ok, msg = "Unrecognized Claude Duet response") => {
    if (!ok) throw Error(msg);
  };
  const CHUNK = 4 * 1024 * 1024;
  const FETCH_TIMEOUT_MS = 30000;
  const timeoutOpt = () =>
    typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
      ? { signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) }
      : {};
  const UUID_RE = /^[a-f0-9-]{36}$/;
  const transfers = (window.__notebooksTransfers ??= Object.create(null));
  const encode = blob =>
    new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onerror = reject;
      reader.onload = () => resolve(reader.result.split(",")[1]);
      reader.readAsDataURL(blob);
    });
  const parseRetryAfter = header => {
    if (!header) return 0;
    const secs = Number(header);
    if (Number.isFinite(secs) && secs >= 0) return Math.ceil(secs * 1000);
    const ms = Date.parse(header) - Date.now();
    return Number.isFinite(ms) && ms > 0 ? ms : 0;
  };
  const httpError = (status, retryAfter, message) => {
    const err = Error(message || `Claude Duet HTTP ${status}`);
    err.status = status;
    const retryAfterMs = parseRetryAfter(retryAfter);
    if (retryAfterMs > 0) err.retryAfterMs = retryAfterMs;
    if (status === 429) err.code = "RATE_LIMIT";
    return err;
  };

  if (operation === "file-chunk") {
    const tkey = "claude_duet:" + id.transfer;
    const pending = transfers[tkey];
    assert(
      pending &&
        pending.token === id.transfer &&
        pending.meta.account === expected &&
        pending.meta.service === "claude_duet" &&
        Number.isSafeInteger(id.offset) &&
        id.offset >= 0 &&
        id.offset % CHUNK === 0 &&
        id.offset < pending.blob.size,
    );
    const end = Math.min(id.offset + CHUNK, pending.blob.size);
    const result = {
      ...pending.meta,
      op: "file-chunk",
      offset: id.offset,
      data: await encode(pending.blob.slice(id.offset, end)),
    };
    if (end === pending.blob.size) delete transfers[tkey];
    return result;
  }

  const urls = performance
    .getEntriesByType("resource")
    .map(e => {
      try {
        return new URL(e.name);
      } catch {
        return null;
      }
    })
    .filter(u => u && u.origin === location.origin);
  const boot = urls.findLast(u => /^\/edge-api\/bootstrap\/[a-f0-9-]+\/app_start$/.test(u.pathname));
  assert(boot, "Missing Claude bootstrap route");
  const org = boot.pathname.split("/")[3];
  assert(UUID_RE.test(org));

  const get = async (url, allowStatuses = []) => {
    const r = await fetch(url, { cache: "no-store", redirect: "error", ...timeoutOpt() });
    if (allowStatuses.includes(r.status)) return { __status: r.status };
    if (!r.ok) {
      const e = httpError(r.status, r.headers.get("retry-after"));
      if (r.status === 404 || r.status === 405) e.code = "FEATURE_UNAVAILABLE";
      throw e;
    }
    assert(r.headers.get("content-type")?.includes("json"), "Expected JSON from Claude Duet");
    return r.json();
  };

  // boundInvoke identifies the account before every operation and the operation checks it
  // again, so these two may reuse an answer up to 5 s old. The check made after reading
  // data is always a fresh request, and it refreshes the cached answer.
  const bootstrap = async () => {
    const at = Date.now();
    const { account } = await get(boot);
    window.__notebooksBoot = { url: boot.href, at, account };
    return account;
  };
  const verifyAccount = async () =>
    assert((await bootstrap())?.uuid === account.uuid, "Account switched");
  const cached = window.__notebooksBoot;
  const account =
    operation !== "account-info" && cached?.url === boot.href && Date.now() - cached.at < 5000
      ? cached.account
      : await bootstrap();
  assert(
    boot.pathname.split("/")[3] === org &&
      account?.uuid &&
      Array.isArray(account.memberships) &&
      account.memberships.some(m => m.organization?.uuid === org),
  );
  const key = account.uuid + "/" + org;
  if (operation === "identify") return key;
  const discovering = operation === "account-info";
  if (!discovering) assert(key === expected, "Account mismatch");

  const sandbox = cid => "/api/organizations/" + org + "/conversations/" + cid + "/wiggle/";

  if (operation === "file") {
    const { cid, mid, name, size, at, path, image } = id;
    assert(UUID_RE.test(cid) && Number.isSafeInteger(size) && size >= 0);
    if (image) assert(UUID_RE.test(image));
    else assert(/^\/mnt\/user-data\/(uploads|outputs)\//.test(path) && !path.split("/").includes(".."));
    const url = image
      ? "/api/organizations/" + org + "/files/" + image + "/contents"
      : sandbox(cid) + "download-file?path=" + encodeURIComponent(path);
    const r = await fetch(url, { redirect: "error", cache: "no-store", ...timeoutOpt() });
    if (r.status !== 200) throw httpError(r.status, r.headers.get("retry-after"));
    const blob = await r.blob();
    assert(blob.size === size);
    await verifyAccount();
    const digest = await crypto.subtle.digest("SHA-256", await blob.arrayBuffer());
    const sha = Array.from(new Uint8Array(digest), v => v.toString(16).padStart(2, "0")).join("");
    const meta = { op: "file", version: 1, service: "claude_duet", account: key, id: cid, mid, name, size, at, sha };
    if (blob.size > CHUNK) {
      const token = crypto.randomUUID();
      transfers["claude_duet:" + token] = { token, blob, meta };
      return { ...meta, chunked: true, transfer: token };
    }
    return { ...meta, data: await encode(blob) };
  }

  if (operation === "memory") {
    // Verified live: /api/organizations/{org}/memory?mode=duet returns 200 with {memory, controls, ...}
    // Identical (account, kind, sha) values are deduplicated against service="claude" in Rust memory.rs.
    const profile = await get("/api/account_profile");
    const snapshot = await get("/api/organizations/" + org + "/memory?mode=duet");
    assert(
      (profile.conversation_preferences === null || typeof profile.conversation_preferences === "string") &&
        (profile.cowork_global_instructions === null ||
          profile.cowork_global_instructions === undefined ||
          typeof profile.cowork_global_instructions === "string") &&
        typeof snapshot.memory === "string",
    );
    let instructions = profile.conversation_preferences ?? "";
    if (typeof profile.cowork_global_instructions === "string" && profile.cowork_global_instructions.trim()) {
      instructions = instructions
        ? instructions + "\n\n" + profile.cowork_global_instructions
        : profile.cowork_global_instructions;
    }
    await verifyAccount();
    return {
      op: "memory",
      service: "claude_duet",
      version: 1,
      account: key,
      instructions,
      memory: snapshot.memory,
    };
  }

  if (discovering || operation === "list") {
    // Verified live: /api/organizations/{org}/chat_conversations_v2?platform=DUET returns {data, has_more, next_cursor}.
    const ids = new Map();
    function remember(cid, updated, title) {
      const revision = typeof updated === "string" || Number.isFinite(updated) ? String(updated) : "";
      const prior = ids.get(cid);
      // Conflicting list snapshots require an authoritative detail read.
      ids.set(cid, revision && (!prior || prior.revision === revision)
        ? { id: cid, title: typeof title === "string" ? title : "", revision }
        : cid);
    }
    for (const archived of [false, true]) {
      const u = new URL("/api/organizations/" + org + "/chat_conversations_v2", location.origin);
      u.searchParams.set("platform", "DUET");
      u.searchParams.set("archived", String(archived));
      u.searchParams.set("limit", "30");
      const seen = new Set();
      let offset = 0;
      let cursor = null;
      let done = false;
      for (let pageNo = 0; pageNo < 5000; pageNo++) {
        if (cursor) {
          u.searchParams.set("cursor", cursor);
          u.searchParams.delete("offset");
        } else {
          u.searchParams.set("offset", String(offset));
          u.searchParams.delete("cursor");
        }
        const page = await get(u);
        assert(typeof page.has_more === "boolean" && Array.isArray(page.data));
        for (const c of page.data) {
          assert(typeof c.uuid === "string" && UUID_RE.test(c.uuid) && !seen.has(c.uuid));
          seen.add(c.uuid);
          if (c.platform === "DUET" || c.platform === "CLAUDE_DUET") {
            remember(c.uuid, c.updated_at, c.name);
          }
        }
        if ((discovering && ids.size) || !page.has_more) {
          done = true;
          break;
        }
        if (typeof page.next_cursor === "string" && page.next_cursor) {
          assert(page.next_cursor !== cursor, "Claude Duet cursor loop");
          cursor = page.next_cursor;
        } else {
          assert(page.data.length > 0 && offset + page.data.length <= 100000);
          offset += page.data.length;
        }
      }
      assert(done, "Claude Duet pagination limit exceeded");
      if (discovering && ids.size) break;
    }
    await verifyAccount();
    if (discovering) {
      return { id: key, label: typeof account.email_address === "string" ? account.email_address : "", hasContent: ids.size > 0 };
    }
    return [...ids.values()];
  }

  assert(operation === "read" && UUID_RE.test(id));
  const j = await get(
    "/api/organizations/" +
      org +
      "/chat_conversations/" +
      id +
      "?tree=True&rendering_mode=messages&render_all_tools=true&include_inline_comparison=true&renders_source_card=true&consistency=strong&return_dangling_human_message=true",
  );
  assert(j.uuid === id && Array.isArray(j.chat_messages) && typeof j.name === "string");
  const messages = [];
  const refs = [];
  // claude.ai writes reports, code and documents with its "artifacts" tool. Each branch
  // carries its own copy, and a message shows every artifact it changed, as it left it.
  const artifactsAfter = new Map();
  const showArtifact = a => {
    const ticks = (a.content.match(/`{3,}/g) || []).reduce((n, run) => Math.max(n, run.length + 1), 3);
    const fence = "`".repeat(ticks);
    const lang =
      { "text/markdown": "markdown", "text/html": "html", "image/svg+xml": "svg",
        "application/vnd.ant.mermaid": "mermaid", "application/vnd.ant.react": "jsx" }[a.type] || a.language;
    return "**Artifact: " + a.title + "**\n" + fence + lang + "\n" + a.content + "\n" + fence;
  };
  const applyArtifact = (had, input) => {
    const next = {
      title: input.title || had?.title || "Artifact",
      type: input.type || had?.type || "",
      language: input.language || had?.language || "",
      content: had?.content ?? "",
    };
    if (input.command !== "update" && typeof input.content === "string") next.content = input.content;
    else if (typeof input.old_str === "string" && typeof input.new_str === "string") {
      // An edit whose target is not here is kept as the edit itself, never dropped.
      next.content = input.old_str && next.content.includes(input.old_str)
        ? next.content.replace(input.old_str, () => input.new_str)
        : next.content + "\n[edit] " + input.old_str + " -> " + input.new_str;
    }
    return next;
  };
  for (const m of j.chat_messages) {
    assert(
      !m.truncated &&
        ["human", "assistant"].includes(m.sender) &&
        Array.isArray(m.content) &&
        Array.isArray(m.files) &&
        Array.isArray(m.attachments),
    );
    const lines = [];
    const artifacts = new Map(artifactsAfter.get(m.parent_message_uuid));
    artifactsAfter.set(m.uuid, artifacts);
    const changed = new Map();
    for (const block of m.content) {
      assert(["text", "thinking", "tool_use", "tool_result"].includes(block.type));
      if (block.type === "text") {
        assert(typeof block.text === "string");
        lines.push(block.text);
      } else if (block.type === "tool_use" && block.name === "artifacts" && typeof block.input?.id === "string") {
        const id = block.input.id;
        artifacts.set(id, applyArtifact(artifacts.get(id), block.input));
        if (!changed.has(id)) changed.set(id, lines.push("") - 1);
      }
    }
    for (const [id, at] of changed) lines[at] = showArtifact(artifacts.get(id));
    if (!lines.length && m.text !== undefined && m.text !== null) {
      assert(typeof m.text === "string", "Invalid Claude Duet message text");
      if (m.text) lines.push(m.text);
    }
    for (const a of m.attachments) {
      assert(typeof a.extracted_content === "string");
      lines.push(a.extracted_content);
    }
    for (const f of m.files) {
      assert(f.success === true && f.file_name && Number.isFinite(Date.parse(f.created_at)));
      const ref = { cid: id, mid: m.uuid, name: f.file_name, size: f.size_bytes, at: Date.parse(f.created_at) };
      if (f.file_kind === "document" && f.path?.startsWith("/mnt/user-data/uploads/")) {
        ref.path = f.path;
      } else if (f.file_kind === "image" || f.file_kind === "document") {
        assert(f.original_asset?.url === "/api/organizations/" + org + "/files/" + f.file_uuid + "/contents");
        ref.image = f.file_uuid;
      } else {
        assert(f.file_kind === "blob" && f.path?.startsWith("/mnt/user-data/uploads/"));
        ref.path = f.path;
      }
      refs.push(ref);
    }
    const text = lines.join("\n");
    if (!text && !m.files.length) continue;
    const at = Date.parse(m.created_at);
    assert(
      Number.isFinite(at) &&
        typeof m.uuid === "string" &&
        m.uuid.length > 0 &&
        (m.parent_message_uuid === null ||
          m.parent_message_uuid === undefined ||
          typeof m.parent_message_uuid === "string"),
    );
    messages.push({
      hasFile: m.files.length > 0,
      id: m.uuid,
      parent: m.parent_message_uuid,
      role: m.sender === "human" ? "user" : "assistant",
      at,
      text,
    });
  }
  const result = await get(sandbox(id) + "list-files");
  assert(result.success === true && Array.isArray(result.files_metadata));
  const msgIds = new Set(messages.map(m => m.id));
  const assistantRaw = j.chat_messages
    .filter(m => m.sender === "assistant")
    .map(m => ({ uuid: m.uuid, raw: JSON.stringify(m.content) }));
  for (const f of result.files_metadata) {
    if (f.path.startsWith("/mnt/user-data/uploads/")) continue;
    assert(f.path.startsWith("/mnt/user-data/outputs/") && Number.isFinite(Date.parse(f.created_at)));
    const matches = assistantRaw.filter(m => m.raw.includes(f.path));
    refs.push({
      cid: id,
      mid: matches.length === 1 && msgIds.has(matches[0].uuid) ? matches[0].uuid : "",
      name: f.path.split("/").pop(),
      size: f.size,
      at: Date.parse(f.created_at),
      path: f.path,
    });
  }
  await verifyAccount();
  return {
    version: 1,
    service: "claude_duet",
    account: key,
    id,
    title: j.name,
    sourceCount: j.chat_messages.length,
    messages,
    refs,
    files: refs.length,
  };
}
