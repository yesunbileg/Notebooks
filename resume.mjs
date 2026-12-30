// Account-bound resumable batch runner for Playwriter (no UI popup clicks required).
// Requires state.expectedAccount so multi-account / Brave container tabs are never mixed.
const fs = await import("node:fs");
const dir = state.repoDir || process.env.NOTEBOOKS_REPO;
if (!dir) throw Error("Set state.repoDir or NOTEBOOKS_REPO to the checkout path");
const scriptsDir = state.scriptsDir || dir;
const hostMap = {
  claude: "https://claude.ai/",
  claude_duet: "https://claude.ai/",
  chatgpt: "https://chatgpt.com/",
  chatgpt_codex: "https://chatgpt.com/",
  chatgpt_dots: "https://chatgpt.com/",
  gemini: "https://gemini.google.com/",
  ai_studio: "https://aistudio.google.com/",
};
const svc = state.service || "chatgpt";
const expected = state.expectedAccount;
if (!expected || typeof expected !== "string")
  throw Error("expectedAccount is required for safe container/account binding");
const prefix = hostMap[svc];
if (!Object.hasOwn(hostMap, svc)) throw Error("Unsupported service: " + svc);

const providerCode = fs.readFileSync(scriptsDir + "/extension/" + svc + ".js", "utf8");
const candidates = context.pages().filter(p => p.url().startsWith(prefix));
let boundPage = null;
const identifyErrors = [];
for (const p of candidates) {
  try {
    const id = await p.evaluate("(" + providerCode + ')("identify")');
    if (id === expected) {
      boundPage = p;
      break;
    }
    identifyErrors.push("account-mismatch");
  } catch (e) {
    identifyErrors.push(e?.message || String(e));
  }
}
if (!boundPage) {
  const detail = identifyErrors.length ? " (" + identifyErrors.join("; ") + ")" : "";
  throw Error("No open tab verified for " + svc + " account" + detail);
}

const manual = fs.readFileSync((state.scriptsDir || dir) + "/manual.mjs", "utf8");
const maxBatches = Number.isInteger(state.maxBatches) && state.maxBatches > 0 ? state.maxBatches : 1;
const runManual = new Function("context", "state", "console", "return (async () => {" + manual + "})();");

let last = null;
for (let i = 0; i < maxBatches; i++) {
  let captured = null;
  const fakeConsole = {
    log: x => {
      if (x && typeof x === "object" && "done" in x) captured = x;
    },
  };
  await runManual(
    context,
    {
      ...state,
      c: boundPage,
      scriptsDir,
      restart: false,
      batch: state.batch ?? 1,
      expectedService: svc,
      expectedAccount: expected,
    },
    fakeConsole,
  );
  last = captured;
  const qNote = last?.quarantined ? ` quarantined=${last.quarantined}` : "";
  console.log(
    "batch",
    i + 1,
    last
      ? `${last.done}/${last.total} (new ${last.new}, changed ${last.changed}, skipped ${last.skipped}, files ${last.filesVerified}, fskip ${last.filesSkipped})${qNote}`
      : "ok",
  );
  if (!last || last.prepared || last.done === last.total || last.quarantined || last.attempted === 0) break;
}
console.log("finished:", JSON.stringify(last));
