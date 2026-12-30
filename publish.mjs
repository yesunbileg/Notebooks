import { notebook } from "./notebooklm.mjs";
import { saveDoc } from "./docs.mjs";
export async function publish(state) {
  // End-to-end persistent publication pipeline over authenticated HTTP:
  //   1. Loads persistent receipts from SQLite (google-receipts) for crash recovery & Doc dedup
  //   2. Reuses existing bound Google Doc IDs (never creates duplicate Docs on crash/retry)
  //   3. Saves pack via private Docs /save + exact read-back receipt (docs.mjs)
  //   4. Reconciles compacted NB Consolidated sources on crash recovery
  //   5. Runs strict-ownership compaction automatically if usableSlots === 0
  //   6. Reports needsRollover (or runs summ-rollover unless disabled) without deleting user sources
  //   7. Attaches verified Doc to NotebookLM + FULL hizoJc read-back verify + persists source receipt
  //   8. Syncs NB Memory separately into the active NotebookLM notebook
  // Never prints/stores cookies or tokens. Never deletes Google Drive Docs or user sources.
  const fs = await import("node:fs");
  const path = await import("node:path");
  const os = await import("node:os");
  const crypto = await import("node:crypto");
  const { spawnSync } = await import("node:child_process");

  const dir = state.repoDir || process.env.NOTEBOOKS_REPO;
  if (!dir) throw Error("Set state.repoDir or NOTEBOOKS_REPO to the checkout path");
  const root = state.archiveRoot || process.env.NOTEBOOKS_HOME || path.join(os.homedir(), "Memory");
  const account = state.googleAccount;
  let notebookId = state.notebookId;
  if (!/^\d{21}$/.test(account || "")) throw Error("Verified googleAccount (21 digits) required");
  if (!notebookId) throw Error("notebookId required");

  const host = (op, extra = {}) => {
    const data = Buffer.from(JSON.stringify({ version: 1, op, account, ...extra }));
    const size = Buffer.alloc(4);
    size.writeUInt32LE(data.length);
    const r = spawnSync(dir + "/target/release/notebooks", ["native"], {
      input: Buffer.concat([size, data]),
      timeout: 60000,
      maxBuffer: 16 * 1024 * 1024,
      env: { ...process.env, NOTEBOOKS_HOME: root },
    });
    if (r.status !== 0 || r.stdout.length < 4 || r.stdout.readUInt32LE() !== r.stdout.length - 4) {
      const err = r.stderr ? r.stderr.toString("utf8").trim().slice(0, 300) : "";
      throw Error(
        "Native host failure (op=" + op + ", status=" + String(r.status) + (err ? ", stderr=" + err : "") + ")",
      );
    }
    return JSON.parse(r.stdout.subarray(4).toString());
  };

  const baseScriptState = { direct: state.direct, repoDir: dir, archiveRoot: root, googleAccount: account };

  const manifestPath = path.join(root, ".data", "packs", "manifest.json");
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  if (manifest?.version !== 1 || !Array.isArray(manifest?.documents)) throw Error("Invalid packs manifest");
  const createEmptyDoc = async () => {
    const direct = state.direct;
    if (direct.account !== account) throw Error("Docs account mismatch");
    const response = await direct.request(new URL("https://docs.google.com/document/u/0/create"), {
      method: "GET",
      redirect: "manual",
      signal: AbortSignal.timeout(20000),
    });
    if (![302, 303].includes(response.status)) throw Error("Unrecognized document creation response");
    const url = new URL(response.headers.get("location"), "https://docs.google.com");
    const m = url.pathname.match(/^\/document\/d\/([\w-]{20,150})\/edit$/);
    if (url.origin !== "https://docs.google.com" || !m) throw Error("Document creation not confirmed");
    return m[1];
  };

  // 1. Preflight readiness, pack hash integrity, and account/destination bindings BEFORE ANY remote mutation.
  const preflight = host("google-preflight");
  if (preflight?.ok !== true || preflight?.ready !== true || preflight?.account !== account) {
    throw Error("Archive preflight failed: " + (preflight?.error || "not ready"));
  }
  const verifiedPackTexts = new Map();
  for (const entry of manifest.documents) {
    const sha = entry?.sha256;
    if (!/^[a-f0-9]{64}$/.test(sha || "")) throw Error("Invalid pack hash in manifest");
    if (verifiedPackTexts.has(sha)) throw Error("Duplicate pack hash in manifest: " + sha);
    const text = fs.readFileSync(path.join(root, ".data", "packs", sha + ".txt"), "utf8");
    const actual = crypto.createHash("sha256").update(text, "utf8").digest("hex");
    if (actual !== sha) throw Error("Pack integrity mismatch for " + sha);
    verifiedPackTexts.set(sha, text);
  }

  // 2. Load persistent receipts from SQLite before any remote mutation.
  const receipts = host("google-receipts");
  if (receipts.ok !== true) throw Error("Could not read persistent Google receipts");

  // Follow prior verified rollover chain automatically if requested (with cycle guard).
  const coveredInPriorRollover = new Set();
  const visitedRollovers = new Set([notebookId]);
  if (state.followRollover !== false) {
    while (receipts.rollovers?.[notebookId]?.verified) {
      const prevNb = notebookId;
      const nextNb = receipts.rollovers[prevNb].new_notebook_id;
      if (!nextNb || visitedRollovers.has(nextNb)) throw Error("Invalid rollover cycle detected for " + prevNb);
      for (const s of Object.values(receipts.sources || {})) {
        if (s.notebook_id === prevNb && s.verified) coveredInPriorRollover.add(s.sha256);
      }
      visitedRollovers.add(nextNb);
      notebookId = nextNb;
    }
  }

  // 3. Verify destination NotebookLM identity before any create/upload/attach mutation.
  const runNblm = (opts) => notebook({ ...baseScriptState, ...opts });
  let nb = await runNblm({ nblmOp: "get", notebookId });
  if (nb?.account !== account || nb?.id !== notebookId) {
    throw Error("NotebookLM destination identity mismatch for " + notebookId);
  }
  const allSourceIds = new Set((nb?.sources || []).map((s) => s.id).filter(Boolean));
  const sourceByDocId = new Map((nb?.sources || []).filter((s) => s.docId).map((s) => [s.docId, s]));
  const summary = {
    uploaded: [],
    skippedDocs: [],
    attached: [],
    skippedSources: [],
    compacted: null,
    rollover: null,
    memory: null,
  };

  for (const [idx, entry] of (manifest.documents || []).entries()) {
    const sha = entry.sha256;
    const packText = verifiedPackTexts.get(sha);
    const docTitle = "NB Pack " + (idx + 1) + " (" + sha.slice(0, 12) + ")";
    const docReceipt = receipts.docs?.[sha] || null;
    let docId = docReceipt?.document_id || null;

    // Per-pack preflight (readiness + hash + existing destination binding) BEFORE creating any Google Doc.
    const itemPreflight = host("google-preflight", { sha256: sha, ...(docId ? { document_id: docId } : {}) });
    if (itemPreflight?.ok !== true || itemPreflight?.ready !== true) {
      throw Error("Preflight rejected before doc create for " + sha);
    }

    if (!docId) docId = await createEmptyDoc();
    const plan = host("google-plan", { sha256: sha, document_id: docId });
    if (plan.ok !== true) {
      throw Error("Archive not ready or google-plan rejected for " + sha + " (docId=" + docId + ")");
    }

    if (!coveredInPriorRollover.has(sha) || !plan.verified) {
      await saveDoc({
        ...baseScriptState,
        documentId: docId,
        packHash: sha,
        plan,
      });
    }
    if (!plan.verified) {
      summary.uploaded.push({ sha, docId });
    } else {
      summary.skippedDocs.push({ sha, docId });
    }

    if (coveredInPriorRollover.has(sha)) {
      summary.skippedSources.push({ sha, docId, coveredByRollover: true });
      continue;
    }
    const srcReceiptKey = notebookId + ":" + sha;
    let srcReceipt = receipts.sources?.[srcReceiptKey] || null;
    if (srcReceipt?.verified && allSourceIds.has(srcReceipt.source_id)) {
      const source = nb.sources.find((s) => s.id === srcReceipt.source_id);
      const merged = !source.docId && /^NB Consolidated /u.test(source.title);
      if (!merged && source.docId !== docId) throw Error("Notebook source binding changed");
      const check = await runNblm({
        nblmOp: merged ? "contains-pack" : "verify-source",
        notebookId,
        sourceId: source.id,
        text: packText,
      });
      if ((merged ? check?.found : check?.ok) !== true) throw Error("Verified NotebookLM source changed");
      summary.skippedSources.push({ sha, docId, sourceId: srcReceipt.source_id });
      continue;
    }
    // Crash recovery: reconcile against NB Consolidated sources before re-uploading.
    if (srcReceipt?.verified && !allSourceIds.has(srcReceipt.source_id)) {
      const consolidated = (nb?.sources || []).filter((s) =>
        /^NB Consolidated \(\d+ sources, \d{4}-\d{2}-\d{2}\)$/.test(s.title)
      );
      let recovered = null;
      for (const c of consolidated) {
        const match = await runNblm({
          nblmOp: "contains-pack",
          notebookId,
          sourceId: c.id,
          text: packText,
        });
        if (match?.found) {
          recovered = c.id;
          break;
        }
      }
      if (recovered) {
        if (
          host("google-source-verified", { sha256: sha, notebook_id: notebookId, source_id: recovered }).ok !== true
        ) {
          throw Error("Failed persisting reconciled source receipt");
        }
        srcReceipt.source_id = recovered;
        receipts.sources[srcReceiptKey] = {
          sha256: sha,
          notebook_id: notebookId,
          source_id: recovered,
          verified: true,
        };
        summary.skippedSources.push({ sha, docId, sourceId: recovered, reconciled: true });
        continue;
      }
    }
    const existingSrc = sourceByDocId.get(docId) || null;
    if (existingSrc) {
      const check = await runNblm({
        nblmOp: "verify-source",
        notebookId,
        sourceId: existingSrc.id,
        text: packText,
      });
      if (check?.ok) {
        if (
          host("google-source-verified", { sha256: sha, notebook_id: notebookId, source_id: existingSrc.id }).ok !==
            true
        ) {
          throw Error("Failed persisting existing source receipt");
        }
        receipts.sources[srcReceiptKey] = {
          sha256: sha,
          notebook_id: notebookId,
          source_id: existingSrc.id,
          verified: true,
        };
        summary.skippedSources.push({ sha, docId, sourceId: existingSrc.id });
        continue;
      }
      throw Error("Existing NotebookLM document source failed verification");
    }
    if ((nb?.usableSlots ?? 0) <= 0) {
      if ((nb?.sourceCount ?? 0) < 50) {
        const ownedSourceIds = Object.values(receipts.sources || {})
          .filter((s) => s.notebook_id === notebookId && s.verified)
          .map((s) => s.source_id);
        const comp = await runNblm({
          nblmOp: "compact",
          notebookId,
          ownedSourceIds,
        });
        summary.compacted = comp;
        if (comp?.compacted && comp.newSourceId && Array.isArray(comp.removedSourceIds)) {
          if (
            host("google-source-compacted", {
              notebook_id: notebookId,
              old_source_ids: comp.removedSourceIds,
              new_source_id: comp.newSourceId,
            }).ok !== true
          ) {
            throw Error("Failed persisting compaction receipt");
          }
          for (const s of Object.values(receipts.sources || {})) {
            if (s.notebook_id === notebookId && comp.removedSourceIds.includes(s.source_id)) {
              s.source_id = comp.newSourceId;
            }
          }
          for (const rid of comp.removedSourceIds) allSourceIds.delete(rid);
          allSourceIds.add(comp.newSourceId);
        }
        nb = await runNblm({ nblmOp: "get", notebookId });
      }
      if ((nb?.usableSlots ?? 0) <= 0) {
        if (state.allowRollover === true || (state.allowRollover !== false && nb.sourceCount === 50)) {
          const ro = await runNblm({
            nblmOp: "summ-rollover",
            rolloverSummaries: state.rolloverSummaries,
            notebookId,
            includeMemory: state.skipMemory !== true,
          });
          if (!ro?.ok || !ro?.coverageComplete || !ro?.newNotebookId) {
            throw Error("Summ rollover incomplete" + (ro?.reason ? ": " + ro.reason : ""));
          }
          if (
            host("google-rollover-verified", {
              old_notebook_id: notebookId,
              new_notebook_id: ro.newNotebookId,
              old_title: ro.oldTitle,
              coverage_sha: ro.coverageSha,
              source_count: ro.sourceCount,
              parts: ro.parts,
            }).ok !== true
          ) {
            throw Error("Failed persisting rollover receipt");
          }
          for (const s of Object.values(receipts.sources || {})) {
            if (s.notebook_id === notebookId && s.verified) coveredInPriorRollover.add(s.sha256);
          }
          summary.rollover = ro;
          notebookId = ro.newNotebookId;

          nb = await runNblm({ nblmOp: "get", notebookId });
          allSourceIds.clear();
          sourceByDocId.clear();
          for (const s of nb?.sources || []) {
            if (s.id) allSourceIds.add(s.id);
            if (s.docId) sourceByDocId.set(s.docId, s);
          }
        } else {
          return { ok: false, needsRollover: true, notebookId };
        }
      }
    }
    const added = await runNblm({
      nblmOp: "add-doc",
      notebookId,
      docId,
      title: docTitle,
      text: packText,
    });
    if (!added?.verified || !added?.sourceId || added?.account !== account) {
      throw Error("NotebookLM add-doc full verification failed for " + sha);
    }
    if (
      host("google-source-verified", { sha256: sha, notebook_id: notebookId, source_id: added.sourceId }).ok !== true
    ) {
      throw Error("Failed persisting added source receipt");
    }
    receipts.sources[notebookId + ":" + sha] = {
      sha256: sha,
      notebook_id: notebookId,
      source_id: added.sourceId,
      verified: true,
    };
    sourceByDocId.set(docId, { id: added.sourceId, docId });
    allSourceIds.add(added.sourceId);
    nb.sourceCount = allSourceIds.size;
    nb.usableSlots = Math.max(0, (nb.usableSlots ?? 1) - 1);
    summary.attached.push({
      sha,
      docId,
      sourceId: added.sourceId,
      title: docTitle,
      alreadyExisted: !!added.alreadyExisted,
    });
  }

  if (state.skipMemory !== true) {
    summary.memory = await runNblm({
      nblmOp: "sync-memory",
      notebookId,
    });
  }
  // Record the fill level for the popup. Publication already succeeded, so only report a failure.
  try {
    const final = await runNblm({ nblmOp: "get", notebookId });
    const saved = host("google-notebook-status", {
      notebook_id: notebookId,
      title: final.title || "",
      source_count: final.sourceCount,
    });
    summary.statusRecorded = saved.ok === true;
  } catch (e) {
    summary.statusRecorded = false;
  }
  return { ok: true, notebookId, ...summary };
}
