// Shared private-API import for Playwriter and the extension. Persistent state lives in Rust.
async function syncBatch({
  service,
  account,
  invoke,
  send,
  restart = false,
  failures = null,
  limit = 3,
  // Chats imported at the same time. Requests are still bounded by rateLimit.
  parallel = 1,
  progress = () => {},
  fileLimit = null,
  rateLimit = null,
  label = "",
}) {
  // Host errors that would fail every chat; any other rejection concerns one chat only.
  const HOST_BROKEN = /lock timeout|archive|database|disk|no space|os error (5|13|28|30|122)\b|stale run|unknown operation|unsupported data|unknown service/i;
  const BATCH_FATAL = /account|identity|session|cancelled|\b(401|403|429)\b|rate limit|too many requests|native|digest|acknowledgement/i;
  const host = async data => {
    if (
      (data.account !== undefined && data.account !== account) ||
      (data.service !== undefined && data.service !== service)
    )
      throw Error("Native account binding mismatch");
    const result = await send({ ...data, version: 1, service, account });
    if (result?.ok !== true) {
      const error = Error(result?.error ? "Native host rejected operation: " + result.error : "Native host rejected operation");
      if (result?.error) Object.assign(error, { code: "HOST_REJECTED", reason: result.error });
      throw error;
    }
    return result;
  };
  const call = async (op, id, item) => {
    if (typeof rateLimit === "function") return rateLimit(() => invoke(op, id, item), op);
    return invoke(op, id, item);
  };
  // Files download side by side, as many as `fileLimit` lets through (one without it).
  // The same reference twice in a chat shares the host's staging file, so it waits.
  const turns = new Map();
  const withFileSlot = (key, fn) => {
    const slot = typeof fileLimit === "function" ? key : "";
    const turn = (turns.get(slot) ?? Promise.resolve()).then(() =>
      typeof fileLimit === "function" ? fileLimit(fn) : fn(),
    );
    turns.set(slot, turn.catch(() => {}));
    return turn;
  };
  // Wall-clock seconds of each step, for the popup.
  const seconds = {};
  const timed = async (name, work) => {
    const start = Date.now();
    try {
      return await work();
    } finally {
      seconds[name] = Math.round(((seconds[name] || 0) + (Date.now() - start) / 1000) * 10) / 10;
    }
  };
  const page = failures ? { batch: limit + 1, deferred: [...failures.keys()] } : {};
  let job = await host({ op: "sync-state", ...page });
  let warning = "";
  if (restart || job.run === null) {
    if (["claude", "claude_duet", "chatgpt", "chatgpt_dots", "chatgpt_codex", "gemini"].includes(service)) {
      try {
        await timed("memory", async () => {
          const mem = await call("memory", account);
          if (mem?.op !== "memory" || mem.service !== service || mem.account !== account)
            throw Error("Memory identity mismatch");
          await host(mem);
        });
      } catch (error) {
        if (!failures || /identity|account switched|cancelled/i.test(error.message)) throw error;
        failures.memory = error.message;
      }
    }
    const known = [];
    // ChatGPT lists newest first, so it can stop where nothing has changed.
    if (service === "chatgpt") {
      try {
        for (let offset = 0; Number.isInteger(offset); ) {
          const reply = await host({ op: "sync-known", offset });
          if (Array.isArray(reply.items)) known.push(...reply.items);
          offset = reply.next;
        }
      } catch (error) {
        // An older host has no such operation: list everything.
        if (error?.code !== "HOST_REJECTED") throw error;
        known.length = 0;
      }
    }
    const items = await timed("list", () => call("list", account, known.length ? known : undefined));
    if (!Array.isArray(items)) throw Error("Unrecognized inventory");
    job = await host({ op: "sync-start", items, full: !known.length, ...page });
    if (job.missing)
      warning = job.missing.missing + " of " + job.missing.previous +
        " previously listed chats are missing. Check the account; the archive keeps them.";
  }
  const report = {
    total: job.total,
    done: job.done,
    attempted: 0,
    new: 0,
    changed: 0,
    skipped: 0,
    empty: 0,
    filesVerified: 0,
    filesSkipped: 0,
    linked: 0,
    filesPending: 0,
    prepared: job.prepared,
    seconds,
    ...(warning ? { warning } : {}),
  };
  const refDescriptor = ref => {
    const native_ref =
      [ref?.native_ref, ref?.source_id, ref?.id, ref?.image, ref?.path].find(v => typeof v === "string" && v) || "";
    if (
      !native_ref ||
      typeof ref?.name !== "string" ||
      !ref.name ||
      !Number.isSafeInteger(ref?.size) ||
      ref.size < 0 ||
      !Number.isSafeInteger(ref?.at) ||
      ref.at < 0
    )
      return null;
    return { native_ref, mid: typeof ref.mid === "string" ? ref.mid : "", name: ref.name, size: ref.size, at: ref.at };
  };
  progress(report);
  if (job.prepared) return report;
  const pending = job.pending.filter(item => !failures?.has(typeof item === "string" ? item : item.id));
  const importChat = async (item, cid) => {
    // Gemini and AI Studio read from the list entry (it carries the title).
    const data = await call("read", account, item.revision && service !== "gemini" && service !== "ai_studio" ? cid : item);
    if (data.id !== cid || data.account !== account || data.service !== service || !Array.isArray(data.messages))
      throw Error("Chat identity changed");
    const { refs = [], ...chat } = data;
    if (!Array.isArray(refs) || data.files !== refs.length) throw Error("Incomplete file inventory");
    const empty = data.sourceCount === 0;
    if (empty && (chat.messages.length || refs.length)) throw Error("Inconsistent empty chat");
    if (!empty) {
      if (!chat.messages.length) throw Error("No readable messages");
      let metadataOnly = 0;
      if (service === "gemini" || service === "ai_studio") {
        const expected = service === "gemini" ? "blocked_cors_reencoded" : "blocked_drive_auth";
        for (const message of chat.messages) {
          if (!message.hasFile && message.fileMeta === undefined) continue;
          if (!Array.isArray(message.fileMeta) || !message.fileMeta.length ||
              message.fileMeta.some(f => f?.status !== expected))
            throw Error("Unknown attachment metadata");
          metadataOnly += message.fileMeta.length;
        }
      }
      const saved = await host(label ? { ...chat, email: label } : chat);
      report.filesPending += metadataOnly;
      const descs = refs.map(refDescriptor);
      const verifiedIdx = new Set();
      if (refs.length && descs.every(Boolean)) {
        const rc = await host({ op: "file-receipts", id: cid, refs: descs });
        if (Array.isArray(rc.verified)) {
          for (const v of rc.verified) {
            const d = descs[v.index];
            if (
              d &&
              v.native_ref === d.native_ref &&
              v.size === d.size &&
              typeof v.file_id === "string" &&
              typeof v.sha256 === "string" &&
              v.file_id === v.sha256.slice(0, 12)
            ) {
              verifiedIdx.add(v.index);
            }
          }
        }
      }
      const downloads = [];
      let broken = false;
      for (let ri = 0; ri < refs.length; ri++) {
        if (verifiedIdx.has(ri)) {
          report.filesVerified++;
          report.filesSkipped++;
          progress(report);
          continue;
        }
        const ref = refs[ri],
          desc = descs[ri];
        const download = async () => {
          // A failed file fails the chat; the ones not yet started are left for the retry.
          if (broken) return;
          const file = await call("file", account, ref);
          if (file.id !== cid || file.account !== account || file.service !== service)
            throw Error("File identity changed");
          const bind = desc ? { native_ref: desc.native_ref } : {};
          let stored;
          if (file.chunked === true) {
            const CHUNK = 4 * 1024 * 1024;
            if (!Number.isSafeInteger(file.size) || file.size <= CHUNK || typeof file.transfer !== "string")
              throw Error("Invalid file transfer");
            let start = 0;
            if (file.ranged === true && file.resumable === true) {
              const state = await host({ ...file, ...bind, op: "file-range-position" });
              start = state.next;
              if (!Number.isSafeInteger(start) || start < 0 || start >= file.size || start % CHUNK !== 0)
                throw Error("Invalid range checkpoint");
            }
            for (let offset = start; offset < file.size; offset += CHUNK) {
              const piece = await call("file-chunk", account, { transfer: file.transfer, offset });
              if (
                piece.op !== (file.ranged === true ? "file-range" : "file-chunk") ||
                piece.offset !== offset ||
                ["service", "account", "id", "mid", "name", "size", "at", "sha", "source_id"].some(
                  k => piece[k] !== file[k],
                )
              )
                throw Error("Chunk identity changed");
              stored = await host({ ...piece, ...bind });
              if (stored.next !== Math.min(offset + CHUNK, file.size)) throw Error("Chunk acknowledgement mismatch");
              report.fileBytes = stored.next;
              report.fileTotalBytes = file.size;
              progress(report);
            }
          } else stored = await host({ ...file, ...bind });
          const sha = file.ranged === true ? stored.sha256 : file.sha;
          if (typeof sha !== "string" || stored.id !== sha.slice(0, 12)) throw Error("File digest mismatch");
          report.filesVerified++;
          report.linked += stored.linked;
        };
        downloads.push(
          withFileSlot(cid + "\n" + JSON.stringify(desc ?? ref), () =>
            download().catch(error => {
              broken = true;
              throw error;
            }),
          ),
        );
      }
      // Every started download ends before the chat is judged, so nothing runs on.
      const failed = (await Promise.allSettled(downloads)).find(r => r.status === "rejected");
      if (failed) throw failed.reason;
      for (const k of ["new", "changed", "skipped"]) report[k] += saved[k];
    } else report.empty++;
    await host({ op: "sync-ack", run: job.run, id: cid, empty, ...(data.emptyAnswers ? { volatile: true } : {}) });
  };
  const queue = pending.slice(0, limit);
  let next = 0,
    fatal = null;
  const worker = async () => {
    while (!fatal && next < queue.length) {
      const item = queue[next++];
      const cid = typeof item === "string" ? item : item.id;
      try {
        await importChat(item, cid);
        report.done++;
      } catch (error) {
        const reason = error?.message || String(error);
        // An account switch or broken host invalidates the whole batch.
        const oneChat = error?.code === "HOST_REJECTED" && !HOST_BROKEN.test(error.reason);
        if (!failures || (!oneChat && (BATCH_FATAL.test(reason) || error?.status === 429))) {
          fatal ??= error;
          return;
        }
        failures.set(cid, reason);
      }
      report.attempted++;
      progress(report);
    }
  };
  // Chats already started finish before a fatal error is reported, so nothing runs on.
  await timed("chats", () =>
    Promise.all(Array.from({ length: Math.min(Math.max(1, parallel), queue.length) }, worker)),
  );
  if (fatal) throw fatal;
  if (failures?.size && pending.length <= limit) {
    // Build the chats that did import before reporting the ones that did not.
    await host({ op: "prepare" });
    const [id, reason] = [...failures].find(([key]) => key !== "memory") || [...failures][0];
    throw Error(failures.size + " unreadable chats pending. First: " + id + " (" + reason + ")");
  }
  if (report.done === report.total) {
    const { built } = await timed("build", () => host({ op: "sync-finish", run: job.run }));
    Object.assign(report, { built, prepared: true });
    progress(report);
  }
  return report;
}
