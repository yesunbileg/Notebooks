// Private Docs client. Select a single document and current pack hash in state.
// No browser click, cookie export, official API, or credential persistence.
const { spawnSync } = await import("node:child_process");
const dir = state.repoDir || process.env.NOTEBOOKS_REPO;
if (!dir) throw Error("Set state.repoDir or NOTEBOOKS_REPO to the checkout path");
const id = state.documentId,
  hash = state.packHash,
  account = state.googleAccount;
if (!/^[\w-]{20,150}$/.test(id) || !/^[a-f0-9]{64}$/.test(hash) || !/^\d{21}$/.test(account))
  throw Error("Document, pack and account required");
function host(op, extra = {}) {
  const data = Buffer.from(JSON.stringify({ version: 1, op, account, sha256: hash, document_id: id, ...extra }));
  const size = Buffer.alloc(4);
  size.writeUInt32LE(data.length);
  const r = spawnSync(dir + "/target/release/notebooks", ["native"], {
    input: Buffer.concat([size, data]),
    timeout: 30000,
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, ...(state.archiveRoot ? { NOTEBOOKS_HOME: state.archiveRoot } : {}) },
  });
  if (r.status !== 0 || r.stdout.length < 4 || r.stdout.readUInt32LE() !== r.stdout.length - 4)
    throw Error("Native host failure (status " + r.status + ")");
  const result = JSON.parse(r.stdout.subarray(4).toString());
  if (result.ok !== true) throw Error("Local publication rejected");
  return result;
}
async function model() {
  const page = await context.newPage();
  try {
    await page.addInitScript(() => {
      let chunk;
      Object.defineProperty(window, "DOCS_modelChunk", {
        configurable: true,
        get: () => chunk,
        set: v => {
          chunk = v;
          if (Number.isSafeInteger(v?.revision)) (window.__nbChunks ??= []).push(v);
        },
      });
    });
    const request = page.waitForRequest(
      r => {
        const u = new URL(r.url());
        return (
          u.origin === "https://docs.google.com" &&
          u.pathname === "/document/d/" + id + "/docos/p/uc" &&
          u.searchParams.get("id") === id &&
          u.searchParams.has("sid") &&
          u.searchParams.has("token")
        );
      },
      { timeout: 30000 },
    );
    const response = await page.goto("https://docs.google.com/document/d/" + id + "/edit", {
      waitUntil: "domcontentloaded",
    });
    if (!response?.ok() || new URL(page.url()).pathname !== "/document/d/" + id + "/edit")
      throw Error("Document unavailable");
    const req = await request;
    const url = new URL(req.url());
    url.pathname = "/document/d/" + id + "/save";
    url.searchParams.delete("reqid");
    const model = await page.evaluate(expected => {
      if (window._docs_flag_initialData?.["docs-pid"] !== expected) throw Error("Account mismatch");
      const chunks = window.__nbChunks || [];
      if (!chunks.length) throw Error("Missing model");
      const revision = Math.max(...chunks.map(c => c.revision));
      if (!Number.isSafeInteger(revision)) throw Error("Missing model");
      const inserts = new Map();
      function collect(commands) {
        for (const c of commands) {
          if (c.ty === "mlti") collect(c.mts);
          if (c.ty === "ds") throw Error("Unexpected deletion");
          if (c.ty === "is") {
            if (inserts.has(c.ibi) && inserts.get(c.ibi) !== c.s) throw Error("Conflicting model");
            inserts.set(c.ibi, c.s);
          }
        }
      }
      for (const c of chunks)
        if (c.revision === revision) for (const part of c.parts || []) collect(part.commands || []);
      let pos = 1,
        content = "";
      for (const [i, s] of [...inserts].sort((a, b) => a[0] - b[0])) {
        if (i !== pos || typeof s !== "string") throw Error("Incomplete model");
        content += s;
        pos += s.length;
      }
      return { revision, content };
    }, account);
    return { page, url: url.href, ...model };
  } catch (e) {
    await page.close();
    throw e;
  }
}
const plan =
  state.plan?.ok === true &&
  state.plan.account === account &&
  state.plan.document_id === id &&
  state.plan.sha256 === hash &&
  typeof state.plan.text === "string"
    ? state.plan
    : host("google-plan");
let m = await model();
try {
  if (m.content !== plan.text) {
    if (m.content !== "") throw Error("Destination not empty or identical");
    const text = plan.text;
    if (text.length > 1_000_000) throw Error("Document exceeds 1,000,000 UTF-16 units");
    if (/[\u0000-\u0008\u000b-\u001f\uE000-\uF8FF]/.test(text))
      throw Error("Unsupported control or private-use character");
    const ack = await m.page.evaluate(
      async ({ url, rev, text, account }) => {
        if (window._docs_flag_initialData?.["docs-pid"] !== account) throw Error("Account changed");
        const u = new URL(url);
        if (u.origin !== location.origin || !u.pathname.endsWith("/save")) throw Error("Save route");
        const body = new URLSearchParams({
          rev: String(rev),
          bundles: JSON.stringify([
            { commands: [{ ty: "is", ibi: 1, s: text }], sid: u.searchParams.get("sid"), reqId: 0 },
          ]),
        });
        const r = await fetch(u, {
          method: "POST",
          body,
          redirect: "error",
          signal: AbortSignal.timeout(25000),
          headers: { "content-type": "application/x-www-form-urlencoded;charset=UTF-8" },
        });
        if (!r.ok) return false;
        const a = JSON.parse((await r.text()).replace(/^\)\]\}'\n?/, ""));
        return (
          a.metadata?.serverRevision === rev &&
          a.metadata?.needsTransformOnClient === false &&
          JSON.stringify(a.revisionRanges) === JSON.stringify([[rev + 1, rev + 1]])
        );
      },
      { url: m.url, rev: m.revision, text, account },
    );
    await m.page.close();
    m = await model();
    if (!ack && m.content !== text) throw Error("Uncertain write; inspect before retry");
  }
  if (m.content !== plan.text) throw Error("Read-back mismatch");
  host("google-verified", { revision: m.revision, content: m.content });
  console.log(
    JSON.stringify({ verified: true, revision: m.revision, utf16: m.content.length, alreadyVerified: plan.verified }),
  );
} finally {
  if (!m.page.isClosed()) await m.page.close();
}
