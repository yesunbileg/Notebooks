// Select a signed-in provider page as state.c. One bounded batch per call.
const { spawnSync } = await import("node:child_process");
const path = await import("node:path");
const fs = await import("node:fs");
const dir = state.repoDir || process.env.NOTEBOOKS_REPO;
if (!dir) throw Error("Set state.repoDir or NOTEBOOKS_REPO to the checkout path");
const scriptsDir = state.scriptsDir || dir;
const hostname = new URL(state.c.url()).hostname;
const service = { "claude.ai": "claude", "gemini.google.com": "gemini", "chatgpt.com": "chatgpt" }[hostname];
if (!service) throw Error("Unsupported provider: " + hostname);
const provider = fs.readFileSync(scriptsDir + "/extension/" + service + ".js", "utf8");
const blockedFile = state.blockedFile || null;
const loadBlocked = () => {
  if (!blockedFile || !fs.existsSync(blockedFile)) return {};
  const raw = fs.readFileSync(blockedFile, "utf8");
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw Error("Corrupt blocked file " + blockedFile + ": " + (err?.message || String(err)));
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed))
    throw Error("Invalid blocked file " + blockedFile + ": expected JSON object");
  return parsed;
};
const saveBlocked = map => {
  if (!blockedFile) return;
  fs.mkdirSync(path.dirname(blockedFile), { recursive: true });
  const tmp = blockedFile + ".tmp." + process.pid;
  fs.writeFileSync(tmp, JSON.stringify(map, null, 2) + "\n", "utf8");
  fs.renameSync(tmp, blockedFile);
};
let activeOp = null,
  activeCid = null,
  activeFileId = null,
  lastReport = null;
const invoke = async (...params) => {
  activeOp = params[0] ?? null;
  if (activeOp === "read") {
    activeCid = typeof params[2] === "string" ? params[2] : (params[2]?.id ?? null);
    activeFileId = null;
  } else if (activeOp === "file") {
    activeCid = params[2]?.cid ?? activeCid;
    activeFileId = params[2]?.id ?? null;
  } else if (activeOp === "list" || activeOp === "memory") {
    activeCid = null;
    activeFileId = null;
  }
  return state.c.evaluate("(" + provider + ")(..." + JSON.stringify(params) + ")");
};
const account = await invoke("identify");
if (
  (state.expectedAccount && account !== state.expectedAccount) ||
  (state.expectedService && service !== state.expectedService)
)
  throw Error("Selected account changed");
function send(data) {
  const body = Buffer.from(JSON.stringify(data));
  const size = Buffer.alloc(4);
  size.writeUInt32LE(body.length);
  const r = spawnSync(dir + "/target/release/notebooks", ["native"], {
    input: Buffer.concat([size, body]),
    timeout: 120000,
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, ...(state.archiveRoot ? { NOTEBOOKS_HOME: state.archiveRoot } : {}) },
  });
  if (r.status !== 0 || r.stdout.length < 4 || r.stdout.readUInt32LE() !== r.stdout.length - 4) {
    const op = typeof data?.op === "string" ? data.op : "unknown";
    const err = r.stderr ? r.stderr.toString("utf8").trim().slice(0, 300) : "";
    throw Error(
      "Native host failed (op=" +
        op +
        ", status=" +
        String(r.status) +
        ", signal=" +
        String(r.signal) +
        ", stdoutLen=" +
        String(r.stdout?.length ?? 0) +
        (err ? ", stderr=" + err : "") +
        ")",
    );
  }
  const res = JSON.parse(r.stdout.subarray(4).toString());
  if (data?.op === "sync-state" && Array.isArray(res?.pending) && blockedFile) {
    const blocked = loadBlocked();
    const keys = Object.keys(blocked);
    if (keys.length) {
      res.pending = res.pending.filter(item => !blocked[typeof item === "string" ? item : item?.id]);
    }
  }
  return res;
}
const syncBatch = eval("(" + fs.readFileSync(scriptsDir + "/extension/sync.js", "utf8") + ")");
const restart = state.restart === true;
state.restart = false;
try {
  const report = await syncBatch({
    service,
    account,
    invoke,
    send,
    restart,
    limit: state.batch ?? 3,
    progress: r => {
      lastReport = r;
      if (r.fileTotalBytes) console.log({ fileBytes: r.fileBytes, fileTotalBytes: r.fileTotalBytes });
    },
  });
  console.log(report);
} catch (e) {
  const msg = e?.message || String(e);
  const isPermanent404 =
    /(api-http:(404|410):\/backend-api\/(files\/download|conversation)|file-http:(404|410|415)\b)/.test(msg);
  if (blockedFile && activeCid && isPermanent404) {
    const blocked = loadBlocked();
    blocked[activeCid] = { error: msg, op: activeOp, file_id: activeFileId, at: new Date().toISOString() };
    saveBlocked(blocked);
    console.log({
      ...(lastReport || {
        total: 0,
        done: 0,
        attempted: 0,
        new: 0,
        changed: 0,
        skipped: 0,
        empty: 0,
        filesVerified: 0,
        filesSkipped: 0,
        linked: 0,
        filesPending: 0,
        prepared: false,
      }),
      quarantined: activeCid,
      quarantineError: msg,
    });
  } else {
    throw e;
  }
}
