// Private NotebookLM (notebook.google.com) HTTP client.
// RPCs previously verified in the web client:
//   wXbhsf (list), rLM1Ne (get), CCqFvf (create), izAoDd (add text/doc),
//   hizoJc (full root[3] read/verify), tGMBJ (delete source), WWINqb (delete notebook).
// Never prints/stores cookies, tokens, or SNlM0e. Never deletes Drive Docs or user sources.
export async function notebook(state) {
  const { spawnSync } = await import("node:child_process");
  const fs = await import("node:fs");
  const path = await import("node:path");
  const os = await import("node:os");
  const crypto = await import("node:crypto");

  const MAX_SOURCES = 50;
  const RESERVED_SLOTS = 2; // Keep room for NB Memory and compaction merge.
  const MAX_WORDS = 500_000;
  const COMPACT_TARGET_WORDS = 450_000;
  const SUMM_PART_TARGET_WORDS = 450_000;

  const mode = state.nblmOp || "list";
  const expected = state.googleAccount;
  if (!/^\d{21}$/.test(expected || "")) throw Error("Verified googleAccount (21 digits) required");
  const root = state.archiveRoot || process.env.NOTEBOOKS_HOME || path.join(os.homedir(), "Memory");

  const direct = state.direct;
  if (!direct || direct.account !== expected || typeof direct.request !== "function") {
    throw Error("Authenticated direct NotebookLM session required");
  }
  const summarize = (text, sha256) => {
    const { status, stdout } = spawnSync(path.join(state.repoDir, "target/release/notebooks"), ["summ"], {
      input: JSON.stringify({ text, sha256 }) + "\n",
      encoding: "utf8",
      maxBuffer: 32 * 1024 * 1024,
      timeout: 30000,
    });
    if (status !== 0) throw Error("Automatic summary failed");
    const result = JSON.parse(stdout)[sha256];
    if (typeof result !== "string" || !result.trim()) throw Error("Missing automatic summary");
    return result;
  };
  let memoryParts = [];
  if (mode === "sync-memory" || (mode === "summ-rollover" && state.includeMemory !== false)) {
    const manifestPath = path.join(root, ".data", "memory-manifest.json");
    if (!fs.existsSync(manifestPath)) throw Error("Missing local memory manifest");
    {
      const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
      if (!Array.isArray(manifest)) throw Error("Invalid memory manifest");
      memoryParts = manifest.map((m, i) => {
        if (!m || typeof m.title !== "string" || !m.title.trim() || !/^[a-f0-9]{64}$/.test(m.sha256 || "")) {
          throw Error("Invalid memory manifest entry at index " + i);
        }
        const text = fs.readFileSync(path.join(root, ".data", `memory-${i + 1}.txt`), "utf8");
        const actual = crypto.createHash("sha256").update(text, "utf8").digest("hex");
        if (actual !== m.sha256) throw Error("Memory part hash mismatch for " + m.title);
        return { title: m.title, sha256: m.sha256, text };
      });
    }
  }

  const result = await (
    async ({
      expected,
      mode,
      notebookId,
      targetNotebookId,
      title,
      docId,
      text,
      sourceId,
      sourceIds,
      ownedSourceIds,
      requireOwned,
      dryRun,
      summaries,
      memoryParts,
      MAX_SOURCES,
      RESERVED_SLOTS,
      MAX_WORDS,
      COMPACT_TARGET_WORDS,
      SUMM_PART_TARGET_WORDS,
    }) => {
      const d = await direct.notebook(expected);
      if (!d || d.S06Grb !== expected || !d.SNlM0e) throw Error("Account mismatch or missing session");
      async function rpc(method, args, sourcePath = notebookId ? "/notebook/" + notebookId : "/") {
        const url = new URL("/_/LabsTailwindUi/data/batchexecute", "https://notebook.google.com");
        url.search = new URLSearchParams({
          rpcids: method,
          "source-path": sourcePath,
          rt: "c",
          _reqid: String(Math.floor(100000 + Math.random() * 900000)),
          bl: d.cfb2h,
          "f.sid": d.FdrFJe,
        });
        const timeoutOpt = typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
          ? { signal: AbortSignal.timeout(30000) }
          : {};
        const r = await direct.request(url, {
          method: "POST",
          redirect: "error",
          ...timeoutOpt,
          headers: { "X-Same-Domain": "1" },
          body: new URLSearchParams({
            at: d.SNlM0e,
            "f.req": JSON.stringify([[[method, JSON.stringify(args), null, "generic"]]]),
          }),
        });
        if (!r.ok) throw Error("RPC HTTP " + r.status + " for " + method);
        const txt = await r.text();
        for (const l of txt.split("\n")) {
          if (!l.startsWith("[[")) continue;
          const entry = JSON.parse(l).find((x) => x[0] === "wrb.fr" && x[1] === method);
          if (entry && typeof entry[2] === "string") return JSON.parse(entry[2]);
        }
        throw Error("Missing wrb.fr payload for " + method);
      }
      const parseSources = (raw) =>
        (Array.isArray(raw) ? raw : []).map((s) => ({
          id: Array.isArray(s?.[0]) ? s[0][0] : null,
          title: typeof s?.[1] === "string" ? s[1] : "",
          docId: typeof s?.[2]?.[0]?.[0] === "string" ? s[2][0][0] : null,
          status: s?.[3]?.[1] ?? null,
        }));
      const getNb = async (id) => {
        const raw = await rpc("rLM1Ne", [id, null, [2], null, 0], "/notebook/" + id);
        const nb = raw?.[0];
        if (
          !Array.isArray(nb) || !Array.isArray(nb[1]) || nb[2] !== id ||
          nb[1].some((s) => typeof s?.[0]?.[0] !== "string" || !s[0][0])
        ) throw Error("Unexpected notebook schema from rLM1Ne");
        return { id, title: typeof nb?.[0] === "string" ? nb[0] : "", sources: parseSources(nb?.[1]) };
      };
      const extractFullText = (raw) => {
        const out = [];
        const walk = (x) => {
          if (typeof x === "string") out.push(x);
          else if (Array.isArray(x)) { for (const v of x) walk(v); }
        };
        walk(raw?.[3] ?? []);
        return out.join(" ");
      };
      const normWs = (s) => s.replace(/\s+/g, " ").trim();
      const sha256 = async (s) => {
        const buf = new TextEncoder().encode(s);
        const dig = await crypto.subtle.digest("SHA-256", buf);
        return Array.from(new Uint8Array(dig), (b) => b.toString(16).padStart(2, "0")).join("");
      };
      const cleanDocMeta = (t) => t.replace(/^\s*Tab\s+\d+\s*\n+/, "").replace(/(?:\s+Arial)+\s*$/, "");
      const readSource = async (nbId, srcId, fromDoc = false) => {
        const raw = await rpc("hizoJc", [[srcId], [2], [2]], "/notebook/" + nbId);
        const rawText = extractFullText(raw);
        const fullText = fromDoc ? cleanDocMeta(rawText) : rawText;
        return { raw, fullText, words: normWs(fullText) ? normWs(fullText).split(" ").length : 0 };
      };
      const stripWs = (s) =>
        s
          .replace(/^[ \t]*(?:[-*•]+|#+)\s+/gm, "")
          .replace(/^[ \t]*={3,}[ \t]*$/gm, "")
          .replace(/\s+/g, "");
      const verifyFullContent = (expectedText, actualText, fromDoc = false) => {
        const exp = stripWs(expectedText);
        const act = stripWs(actualText);
        if (!exp.length) return false;
        if (act === exp) return true;
        if (fromDoc) {
          return act.replace(/^Tab\d+/, "").replace(/(?:Arial)+$/, "") === exp;
        }
        return false;
      };
      const countWords = (s) => (s.trim() ? s.trim().split(/\s+/).length : 0);
      const addTextVerified = async (nbId, partTitle, body) => {
        const added = await rpc(
          "izAoDd",
          [
            [[null, [partTitle, body], null, null, null, null, null, null, null, null, 1]],
            nbId,
            [2],
            [1, null, null, null, null, null, null, null, null, null, [1]],
          ],
          "/notebook/" + nbId,
        );
        const sid = added?.[0]?.[0]?.[0]?.[0];
        if (!sid) throw Error("add-text failed for " + partTitle);
        const { fullText, words } = await readSource(nbId, sid);
        if (!verifyFullContent(body, fullText)) {
          await rpc("tGMBJ", [[[sid]]], "/notebook/" + nbId).catch(() => {});
          throw Error("Full content verification failed for " + partTitle + "; rolled back");
        }
        return { sourceId: sid, words, chars: fullText.length, sha256: await sha256(body) };
      };

      const syncMemoryInto = async (nbId) => {
        const nb = await getNb(nbId);
        const added = [],
          skipped = [],
          removed = [];
        // A title alone is insufficient evidence for deleting an existing source.
        for (const source of nb.sources.filter((s) => /^NB Memory( \d+)?$/.test(s.title))) {
          const { fullText } = await readSource(nbId, source.id);
          if (!/SHA256:\s*[a-f0-9]{64}\s*$/.test(fullText)) {
            throw Error("Unrecognized existing memory source");
          }
        }
        const wantedTitles = new Set(memoryParts.map((p) => p.title));
        let currentCount = nb.sources.length;
        for (const part of memoryParts) {
          if (countWords(part.text) + 2 > MAX_WORDS) throw Error(part.title + " exceeds 500,000 words");
          const existing = nb.sources.filter((s) => s.title === part.title);
          const marker = "SHA256: " + part.sha256;
          const expectedPayload = part.text + "\n" + marker + "\n";
          let upToDate = false;
          for (const ex of existing) {
            const { fullText } = await readSource(nbId, ex.id);
            if (verifyFullContent(expectedPayload, fullText)) {
              upToDate = true;
              break;
            }
          }
          if (upToDate) {
            skipped.push(part.title);
            continue;
          }
          if (currentCount >= MAX_SOURCES) throw Error("No free slot for " + part.title);
          const saved = await addTextVerified(nbId, part.title, expectedPayload);
          currentCount++;
          added.push({ title: part.title, sourceId: saved.sourceId, sha256: part.sha256, words: saved.words });
          if (existing.length) {
            await rpc("tGMBJ", [existing.map((x) => [x.id])], "/notebook/" + nbId);
            removed.push(...existing.map((x) => x.id));
            currentCount = Math.max(0, currentCount - existing.length);
          }
        }
        const stale = nb.sources.filter((s) => /^NB Memory( \d+)?$/.test(s.title) && !wantedTitles.has(s.title));
        if (stale.length) {
          await rpc("tGMBJ", [stale.map((x) => [x.id])], "/notebook/" + nbId);
          removed.push(...stale.map((x) => x.id));
        }
        return { added, skipped, removed };
      };

      if (mode === "list") {
        const raw = await rpc("wXbhsf", [null, 1, null, [2]], "/");
        if (!Array.isArray(raw)) throw Error("Unexpected list schema from wXbhsf");
        const items = Array.isArray(raw?.[0]) ? raw[0] : [];
        return {
          account: d.S06Grb,
          count: items.length,
          notebooks: items.map((n) => {
            const sources = parseSources(n?.[1]);
            return {
              id: typeof n?.[2] === "string" ? n[2] : null,
              title: typeof n?.[0] === "string" ? n[0] : "",
              sourceCount: sources.length,
              freeSlots: Math.max(0, MAX_SOURCES - sources.length),
              usableSlots: Math.max(0, MAX_SOURCES - RESERVED_SLOTS - sources.length),
            };
          }),
        };
      }
      if (mode === "create") {
        if (!title) throw Error("title required");
        const raw = await rpc(
          "CCqFvf",
          [title, null, null, [2], [1, null, null, null, null, null, null, null, null, null, [1]]],
          "/",
        );
        const id = typeof raw?.[2] === "string" ? raw[2] : null;
        if (!id) throw Error("Create notebook failed");
        return { account: d.S06Grb, id, title };
      }
      if (!notebookId) throw Error("notebookId required");
      if (mode === "get") {
        const nb = await getNb(notebookId);
        return {
          account: d.S06Grb,
          ...nb,
          sourceCount: nb.sources.length,
          freeSlots: Math.max(0, MAX_SOURCES - nb.sources.length),
          usableSlots: Math.max(0, MAX_SOURCES - RESERVED_SLOTS - nb.sources.length),
        };
      }
      if (mode === "contains-pack") {
        if (!sourceId || typeof text !== "string" || !text.length) throw Error("sourceId and text required");
        const { fullText } = await readSource(notebookId, sourceId);
        const needle = stripWs(text);
        return {
          account: d.S06Grb,
          notebookId,
          sourceId,
          found: needle.length > 0 && stripWs(fullText).includes(needle),
        };
      }
      if (mode === "verify-source") {
        if (!sourceId) throw Error("sourceId required");
        const { fullText, words } = await readSource(notebookId, sourceId);
        const exactOk = typeof text === "string" ? verifyFullContent(text, fullText, true) : fullText.length > 0;
        const exactMatch = typeof text === "string" ? fullText === text : false;
        return {
          account: d.S06Grb,
          notebookId,
          sourceId,
          ok: exactOk,
          exactMatch,
          words,
          chars: fullText.length,
          sha256: await sha256(stripWs(fullText)),
        };
      }
      if (mode === "add-doc") {
        if (!docId || !title) throw Error("docId and title required");
        const nb = await getNb(notebookId);
        // Idempotency guard: if this exact Doc is already attached, verify & reuse it.
        const existing = nb.sources.find((s) => s.docId === docId);
        if (existing) {
          const { fullText, words } = await readSource(notebookId, existing.id);
          const verified = typeof text === "string" ? verifyFullContent(text, fullText, true) : fullText.length > 0;
          if (!verified) throw Error("Existing source for docId failed content verification: " + existing.id);
          return {
            account: d.S06Grb,
            notebookId,
            sourceId: existing.id,
            docId,
            verified: true,
            alreadyExisted: true,
            words,
            chars: fullText.length,
          };
        }
        if (nb.sources.length >= MAX_SOURCES - RESERVED_SLOTS) {
          throw Error("Not enough free source slots; run compact first");
        }
        const added = await rpc("izAoDd", [
          [[[docId, "application/vnd.google-apps.document", 1, title]]],
          notebookId,
          [2],
          [1, null, null, null, null, null, null, null, null, null, [1]],
        ]);
        const sid = added?.[0]?.[0]?.[0]?.[0];
        if (!sid) throw Error("add-doc failed");
        const { fullText, words } = await readSource(notebookId, sid);
        const verified = typeof text === "string" ? verifyFullContent(text, fullText, true) : fullText.length > 0;
        if (!verified) {
          await rpc("tGMBJ", [[[sid]]], "/notebook/" + notebookId).catch(() => {});
          throw Error("Full content verification failed for added Doc source " + sid);
        }
        return { account: d.S06Grb, notebookId, sourceId: sid, docId, verified, words, chars: fullText.length };
      }
      if (mode === "add-text") {
        if (!title || typeof text !== "string" || !text.length) throw Error("title and text required");
        if (countWords(text) > MAX_WORDS) throw Error("Exceeds 500,000 word limit");
        const nb = await getNb(notebookId);
        if (nb.sources.length >= MAX_SOURCES) throw Error("Notebook at 50 source limit");
        const saved = await addTextVerified(notebookId, title, text);
        return {
          account: d.S06Grb,
          notebookId,
          sourceId: saved.sourceId,
          title,
          verified: true,
          words: saved.words,
          chars: saved.chars,
        };
      }
      if (mode === "delete-source") {
        const ids = Array.isArray(sourceIds) && sourceIds.length ? sourceIds : sourceId ? [sourceId] : [];
        if (!ids.length) throw Error("sourceId(s) required");
        await rpc("tGMBJ", [ids.map((x) => [x])], "/notebook/" + notebookId);
        return { account: d.S06Grb, notebookId, deleted: ids };
      }
      if (mode === "compact") {
        const nb = await getNb(notebookId);
        if (nb.sources.length >= MAX_SOURCES) throw Error("No free slot to stage compacted source");
        if (!requireOwned) throw Error("Compaction requires verified source ownership");
        const ownedSet = new Set(ownedSourceIds);
        const candidates = nb.sources.filter((s) => !/^NB Memory( \d+)?$/.test(s.title) && ownedSet.has(s.id));
        const loaded = [];
        for (const s of candidates) {
          const { fullText, words } = await readSource(notebookId, s.id, !!s.docId);
          if (fullText.trim()) loaded.push({ ...s, fullText, words });
        }
        loaded.sort((a, b) => a.words - b.words);
        const picked = [];
        let mergedBody = "";
        let totalWords = 0;
        for (const item of loaded) {
          if (item.words >= COMPACT_TARGET_WORDS) continue;
          const piece = "=== SOURCE: " + item.title + " (" + item.id + ") ===\n" + item.fullText;
          const candidateBody = mergedBody ? mergedBody + "\n\n" + piece : piece;
          const candidateWords = countWords(candidateBody);
          if (candidateWords <= COMPACT_TARGET_WORDS) {
            picked.push(item);
            mergedBody = candidateBody;
            totalWords = candidateWords;
          }
        }
        if (picked.length < 2) {
          return {
            account: d.S06Grb,
            notebookId,
            compacted: false,
            reason: "fewer than 2 owned undersized sources",
            protectedCount: nb.sources.length - candidates.length,
          };
        }
        if (totalWords > MAX_WORDS) throw Error("Compacted body exceeds 500,000 word limit");
        const mergedTitle = "NB Consolidated (" + picked.length + " sources, " + new Date().toISOString().slice(0, 10) +
          ")";
        const saved = await addTextVerified(notebookId, mergedTitle, mergedBody);
        await rpc("tGMBJ", [picked.map((p) => [p.id])], "/notebook/" + notebookId);
        return {
          account: d.S06Grb,
          notebookId,
          compacted: true,
          newSourceId: saved.sourceId,
          newTitle: mergedTitle,
          mergedCount: picked.length,
          totalWords,
          removedSourceIds: picked.map((p) => p.id),
        };
      }
      if (mode === "sync-memory") {
        const memRes = await syncMemoryInto(notebookId);
        return { account: d.S06Grb, notebookId, ...memRes };
      }
      if (mode === "summ-rollover") {
        // Match explicitly supplied summaries to exact source contents.
        // NEVER deletes old notebook or any source in it.
        const oldNb = await getNb(notebookId);
        const oldTitle = oldNb.title || notebookId;
        const ledger = [];
        const missing = [];
        const sections = [];
        const memorySkipped = [];
        for (const s of oldNb.sources) {
          if (/^NB Memory( \d+)?$/.test(s.title)) {
            memorySkipped.push({ id: s.id, title: s.title });
            continue;
          }
          try {
            const { fullText, words } = await readSource(notebookId, s.id, !!s.docId);
            if (!fullText.trim()) {
              missing.push({ id: s.id, title: s.title, reason: "empty" });
              ledger.push({ id: s.id, title: s.title, status: "empty", words: 0 });
              continue;
            }
            const digest = await sha256(fullText);
            ledger.push({ id: s.id, title: s.title, docId: s.docId || "", status: "covered", words, sha256: digest });
            const reviewed = summaries[digest];
            const summary = reviewed ?? summarize(fullText, digest);
            if (typeof summary !== "string" || !summary.trim()) {
              throw Error("Invalid source summary for " + s.id);
            }
            sections.push({
              id: s.id,
              title: s.title,
              block: "=== SUMM SOURCE ===\nNotebook: " +
                oldTitle +
                " (" +
                notebookId +
                ")\nSource ID: " +
                s.id +
                "\nTitle: " +
                s.title +
                "\nWords: " +
                words +
                "\nSHA256: " +
                digest +
                (reviewed ? "\nReviewed summary:\n" : "\nAutomatic excerpts:\n") +
                (summary || fullText).trim() +
                "\n",
              words,
            });
          } catch (err) {
            missing.push({ id: s.id, title: s.title, reason: err?.message || "unreadable" });
            ledger.push({ id: s.id, title: s.title, status: "unreadable", words: 0 });
          }
        }
        if (missing.length) {
          return {
            account: d.S06Grb,
            ok: false,
            oldNotebookId: notebookId,
            oldTitle,
            coverageComplete: false,
            missing,
            ledger,
          };
        }
        const ledgerHeader = "COVERAGE LEDGER\nOld Notebook: " +
          oldTitle +
          " (" +
          notebookId +
          ")\n" +
          "Covered Sources: " +
          sections.length +
          "\nMissing/Unreadable: 0\n" +
          "Separated NB Memory Sources: " +
          memorySkipped.length +
          "\n" +
          ledger
            .map(
              (l, i) =>
                "Item " +
                (i + 1) +
                ": " +
                l.title +
                " | ID: " +
                l.id +
                " | Words: " +
                l.words +
                " | SHA256: " +
                l.sha256,
            )
            .join("\n") +
          "\n========================================\n\n";
        const splitOversizedBlock = (block, limit) => {
          if (countWords(block) <= limit) return [block];
          const lines = block.split("\n");
          const chunks = [];
          let buf = "";
          const pushWords = (line) => {
            const words = line.trim().split(/\s+/).filter(Boolean);
            for (let i = 0; i < words.length; i += limit) {
              chunks.push(words.slice(i, i + limit).join(" "));
            }
          };
          for (const line of lines) {
            if (countWords(line) > limit) {
              if (buf) {
                chunks.push(buf);
                buf = "";
              }
              pushWords(line);
              continue;
            }
            const next = buf ? buf + "\n" + line : line;
            if (buf && countWords(next) > limit) {
              chunks.push(buf);
              buf = line;
            } else {
              buf = next;
            }
          }
          if (buf) chunks.push(buf);
          return chunks;
        };
        const parts = [];
        const headerWords = countWords(ledgerHeader);
        let cur = ledgerHeader;
        let curWords = headerWords;
        let partIndex = 1;
        for (const sec of sections) {
          const subBlocks = splitOversizedBlock(sec.block, SUMM_PART_TARGET_WORDS - 500);
          for (const [si, sb] of subBlocks.entries()) {
            const tagged = subBlocks.length > 1
              ? "[SPLIT " + (si + 1) + "/" + subBlocks.length + " for " + sec.id + "]\n" + sb
              : sb;
            const w = countWords(tagged);
            if (curWords > 0 && curWords + w > SUMM_PART_TARGET_WORDS) {
              if (curWords > headerWords || partIndex > 1) {
                parts.push({
                  title: partIndex === 1 ? "Summ of " + oldTitle : "Summ of " + oldTitle + " (" + partIndex + ")",
                  text: cur,
                });
                partIndex++;
                cur = "CONTINUATION: Summ of " +
                  oldTitle +
                  " (Part " +
                  partIndex +
                  ")\n========================================\n\n";
                curWords = countWords(cur);
              }
            }
            if (countWords(cur + tagged + "\n") > MAX_WORDS) {
              throw Error("Rollover part exceeds 500,000 word limit for " + sec.id);
            }
            cur += tagged + "\n";
            curWords = countWords(cur);
          }
        }
        if (sections.length) {
          parts.push({
            title: partIndex === 1 ? "Summ of " + oldTitle : "Summ of " + oldTitle + " (" + partIndex + ")",
            text: cur,
          });
        }
        const totalNeeded = parts.length + (memoryParts.length || 0);
        // Leave space for the pending pack plus memory and the merge slot.
        if (totalNeeded > MAX_SOURCES - 2 || parts.length >= MAX_SOURCES - RESERVED_SLOTS) {
          return {
            account: d.S06Grb,
            ok: false,
            oldNotebookId: notebookId,
            oldTitle,
            coverageComplete: false,
            needsSummarization: true,
            reason: "Rollover needs " + totalNeeded +
              " sources. Supply shorter state.rolloverSummaries keyed by SHA-256 to leave room for the next pack.",
            ledger,
          };
        }
        const coverageSha = await sha256(JSON.stringify(ledger));
        if (dryRun) {
          return {
            account: d.S06Grb,
            ok: true,
            dryRun: true,
            ledger,
            oldNotebookId: notebookId,
            oldTitle,
            coverageComplete: true,
            coverageSha,
            sourceCount: sections.length,
            memorySeparated: memorySkipped.length,
            parts: parts.map((p) => ({ title: p.title, words: countWords(p.text), chars: p.text.length })),
          };
        }
        if (targetNotebookId === notebookId) throw Error("Cannot roll over onto the old notebook");
        // Reserve before creating. A lost response must never trigger a second create.
        const key = await sha256(JSON.stringify([expected, notebookId]));
        const stage = path.join(root, ".data", "rollover-" + key);
        const fingerprint = await sha256(JSON.stringify([coverageSha, parts]));
        const reserve = (name) => {
          try {
            fs.writeFileSync(path.join(stage, name), fingerprint, { flag: "wx", mode: 0o600, flush: true });
          } catch (err) {
            if (err.code !== "EEXIST") throw err;
            throw Error("Unconfirmed rollover write: " + name);
          }
        };
        fs.mkdirSync(stage, { recursive: true, mode: 0o700 });
        const dest = path.join(stage, "target.json");
        let newNbId = targetNotebookId || null;
        if (fs.existsSync(dest)) {
          const prior = JSON.parse(fs.readFileSync(dest, "utf8"));
          if (prior.fingerprint !== fingerprint || !prior.id || (newNbId && prior.id !== newNbId)) {
            throw Error("Rollover checkpoint conflict");
          }
          newNbId = prior.id;
        } else if (!newNbId) {
          reserve("create");
        }
        if (!newNbId) {
          const created = await rpc(
            "CCqFvf",
            ["Summ of " + oldTitle, null, null, [2], [1, null, null, null, null, null, null, null, null, null, [1]]],
            "/",
          );
          newNbId = typeof created?.[2] === "string" ? created[2] : null;
          if (!newNbId || newNbId === notebookId) throw Error("Failed creating rollover notebook");
        }
        if (typeof newNbId !== "string" || newNbId === notebookId) throw Error("Invalid rollover target");
        if (!fs.existsSync(dest)) {
          fs.writeFileSync(dest, JSON.stringify({ fingerprint, id: newNbId }), {
            flag: "wx", mode: 0o600, flush: true,
          });
        }
        const target = await getNb(newNbId);
        if (target.title !== "Summ of " + oldTitle) throw Error("Rollover destination title mismatch");
        const uploadedParts = [];
        for (const p of parts) {
          const matches = target.sources.filter((source) => source.title === p.title);
          if (matches.length > 1) throw Error("Duplicate rollover part");
          if (matches.length) {
            const sourceId = matches[0].id;
            const { fullText, words } = await readSource(newNbId, sourceId);
            if (!verifyFullContent(p.text, fullText)) throw Error("Rollover part content mismatch");
            uploadedParts.push({ title: p.title, sourceId, words, sha256: await sha256(p.text) });
            continue;
          }
          reserve("part-" + uploadedParts.length);
          const saved = await addTextVerified(newNbId, p.title, p.text);
          uploadedParts.push({ title: p.title, sourceId: saved.sourceId, words: saved.words, sha256: saved.sha256 });
        }
        const memoryResult = memoryParts.length ? await syncMemoryInto(newNbId) : null;
        return {
          account: d.S06Grb,
          ok: true,
          coverageComplete: true,
          oldNotebookId: notebookId,
          newNotebookId: newNbId,
          oldTitle,
          coverageSha,
          sourceCount: sections.length,
          memorySeparated: memorySkipped.length,
          parts: uploadedParts,
          memory: memoryResult,
        };
      }
      throw Error("Unsupported mode: " + mode);
    }
  )(
    {
      expected,
      mode,
      notebookId: state.notebookId,
      targetNotebookId: state.targetNotebookId || null,
      title: state.title,
      docId: state.docId,
      text: state.text,
      sourceId: state.sourceId,
      sourceIds: state.sourceIds,
      ownedSourceIds: state.ownedSourceIds,
      requireOwned: Array.isArray(state.ownedSourceIds),
      dryRun: !!state.dryRun,
      summaries: state.rolloverSummaries || {},
      memoryParts,
      MAX_SOURCES,
      RESERVED_SLOTS,
      MAX_WORDS,
      COMPACT_TARGET_WORDS,
      SUMM_PART_TARGET_WORDS,
    },
  );
  return result;
}
