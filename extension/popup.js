const el = id => document.getElementById(id);
if (typeof chrome !== "undefined" && chrome.runtime?.getManifest && el("version")) {
  el("version").textContent = "v" + chrome.runtime.getManifest().version;
}
// Keeps the parallel-account input inside 1–64 and returns the value used.
function readConcurrency() {
  const value = Math.max(1, Math.min(64, Math.floor(Number(el("concurrency").value) || 64)));
  el("concurrency").value = String(value);
  return value;
}
const companies = {
  google: ["gemini", "ai_studio"],
  openai: ["chatgpt", "chatgpt_codex", "chatgpt_dots"],
  anthropic: ["claude", "claude_duet"],
};
const pickers = Object.keys(companies);
let discovered = [], unavailable = 0;
let groups = [];
let notebookLmAccounts = [], notebookLmUnavailable = 0, notebookLmFailure = "";
function groupAccounts(entries) {
  const byId = new Map();
  for (const entry of entries) {
    const company = pickers.find(id => companies[id].includes(entry.service));
    if (!company) continue;
    // ChatGPT uses the workspace ID. Its task adapter prefixes it with the user ID.
    const id = company === "openai" ? entry.account.split("/").at(-1) : entry.account;
    const key = company + ":" + id;
    if (!byId.has(key)) byId.set(key, { company, key, id, entries: [] });
    byId.get(key).entries.push(entry);
  }
  return [...byId.values()];
}
function selection() {
  return groups.filter(g => ["all", g.key].includes(el(g.company).value));
}
function notebookSelection() {
  return notebookLmAccounts.find(account => account.key === el("notebooklm-account").value);
}
function populateNotebookLmPicker(entries) {
  const picker = el("notebooklm-account");
  const previous = picker.value;
  notebookLmAccounts = Array.isArray(entries) ? entries : [];
  picker.replaceChildren();
  if (!notebookLmAccounts.length) {
    picker.add(new Option("No NotebookLM tabs", ""));
    picker.value = "";
    picker.disabled = true;
    return;
  }
  picker.add(new Option("Select NotebookLM tab", ""));
  for (const account of notebookLmAccounts) {
    picker.add(new Option(account.label || account.account.slice(-6), account.key));
  }
  // Never silently select an old/regular tab; require explicit tab selection.
  picker.value = notebookLmAccounts.some(account => account.key === previous) ? previous : "";
  picker.disabled = false;
}
function busy(locked) {
  const sources = selection().flatMap(g => g.entries);
  for (const id of pickers) el(id).disabled = locked || !groups.some(g => g.company === id);
  for (const id of ["sync", "resume"]) el(id).disabled = locked || !sources.length;
  el("concurrency").disabled = el("toggle").disabled = locked || !groups.length;
  el("refresh").disabled = locked;
  el("memory").disabled = locked || !sources.some(a => a.capabilities?.memory !== false);
  el("notebooklm-account").disabled = locked || !notebookLmAccounts.length;
  el("session").disabled = locked || !notebookSelection();
}
function updateSelection() {
  const selected = selection();
  const sources = selected.flatMap(g => g.entries);
  el("toggle").textContent = selected.length ? "Clear" : "Select all";
  el("action").textContent = selected.length
    ? "Sync " + selected.length + (selected.length === 1 ? " account" : " accounts")
    : "Select accounts to sync";
  const hints = [];
  if (sources.length && sources.every(a => a.capabilities?.memory === false)) hints.push("Memory unavailable");
  if (sources.length && sources.every(a => a.capabilities?.fileBytes === false)) hints.push("Text and file details only");
  if (unavailable) hints.push(unavailable + (unavailable === 1 ? " AI tab unavailable" : " AI tabs unavailable"));
  if (notebookLmUnavailable) hints.push(notebookLmUnavailable + (notebookLmUnavailable === 1 ? " NotebookLM tab unavailable" : " NotebookLM tabs unavailable") + (notebookLmFailure ? " · " + notebookLmFailure : ""));
  el("hint").textContent = hints.join(" · ");
}
function allValue(id) {
  const entries = groups.filter(g => g.company === id);
  return entries.length === 1 ? entries[0].key : "all";
}
function populatePickers() {
  for (const id of pickers) {
    const picker = el(id);
    const previous = picker.value;
    const entries = groups.filter(g => g.company === id);
    if (!entries.length) {
      picker.replaceChildren(new Option("No accounts", ""));
      picker.value = "";
      continue;
    }
    picker.replaceChildren();
    if (entries.length > 1) picker.add(new Option("All accounts (" + entries.length + ")", "all"));
    picker.add(new Option("Skip", "skip"));
    const names = entries.map(g => g.entries.find(e => e.label)?.label || g.id);
    entries.forEach((g, i) => {
      const label = names[i];
      const duplicate = names.indexOf(label) !== names.lastIndexOf(label);
      const opt = new Option(duplicate ? label + " · " + g.id.slice(-6) : label, g.key);
      opt.title = label + " · " + g.id;
      picker.add(opt);
    });
    picker.value = !previous || previous === "all" ? allValue(id) :
      entries.some(g => g.key === previous) ? previous : "skip";
  }
}
function renderState(state) {
  if (!state) return;
  if (Number.isInteger(state.concurrency) && document.activeElement !== el("concurrency"))
    el("concurrency").value = String(state.concurrency);
  const totalAcc = state.totalAccounts || 0,
    finishedAcc = (state.doneAccounts || 0) + (state.failedAccounts || 0) + (state.skippedAccounts || 0);
  el("bar").max = totalAcc || 1;
  el("bar").value = finishedAcc;
  el("pickers").hidden = el("actions").hidden = !!state.running;
  el("background-note").hidden = !state.running;
  el("bar").hidden = !state.running || !totalAcc;
  const t = state.totals || {};
  if (state.running) {
    el("status").textContent = state.mode === "memory" ? "Syncing memory" :
      state.mode === "resume" ? "Resuming sync" : "Syncing chats";
    el("report").textContent = totalAcc
      ? finishedAcc + " of " + totalAcc + (totalAcc === 1 ? " source processed" : " sources processed") +
        (state.mode !== "memory" ? "\n" + (t.new || 0) + " new · " + (t.changed || 0) + " updated" : "") +
        (t.filesPending ? " · metadata only " + t.filesPending : "")
      : "Preparing accounts…";
  } else if (state.message) {
    const failed = state.failedAccounts || state.message.startsWith("Stopped");
    el("status").textContent = failed ? "Needs attention" : "Sync complete";
    el("report").textContent = state.failedAccounts ? state.failedAccounts +
      (state.failedAccounts === 1 ? " source needs a retry." : " sources need a retry.") +
      "\nCheck the errors below." :
      failed || !totalAcc || state.mode === "memory" ? state.message :
      (t.new || 0) + " new · " + (t.changed || 0) + " updated\n" +
      (t.filesVerified || 0) + " files verified" + (t.filesPending ? " · metadata only " + t.filesPending : "");
  }
  const list = el("list");
  list.replaceChildren();
  for (const a of Object.values(state.accounts || {})) {
    const row = document.createElement("div");
    row.className = "acc " + (a.status || "queued");
    const left = document.createElement("div");
    left.className = "name";
    const name = { chatgpt_codex: "OpenAI tasks", claude_duet: "Claude Duet" }[a.service]
      || discovered.find(d => d.service === a.service)?.providerName || a.service;
    left.textContent = name + " · " + (a.label || a.account);
    if (a.error) {
      const err = document.createElement("div");
      err.className = "err";
      err.textContent = a.error;
      left.appendChild(err);
    }
    if (a.warning) {
      const note = document.createElement("div");
      note.className = "err";
      note.textContent = a.warning;
      left.appendChild(note);
    }
    const st = document.createElement("div");
    st.className = "st";
    if (a.status === "done") st.textContent = a.total ? "✓ " + a.done + "/" + a.total : "✓";
    else if (a.status === "error") st.textContent = "Failed" + (a.total ? " " + a.done + "/" + a.total : "");
    else if (a.status === "running") st.textContent = a.total ? a.done + "/" + a.total : "…";
    else if (a.status === "cancelled") st.textContent = "stopped";
    else if (a.status === "unsupported") st.textContent = "Unavailable";
    else st.textContent = "queued";
    if (a.seconds) st.textContent += " · " + a.seconds + "s";
    const times = Object.entries(a.steps || {});
    if (times.length) {
      const detail = document.createElement("div");
      detail.className = "times";
      detail.textContent = times.map(([step, s]) => step + " " + s + "s").join(" · ");
      left.appendChild(detail);
    }
    row.append(left, st);
    list.appendChild(row);
  }
  busy(!!state.running);
}
async function refresh() {
  const resp = await chrome.runtime.sendMessage({ type: "refresh" });
  if (!resp?.ok) throw Error(resp?.error || "Account discovery failed");
  discovered = resp.accounts || [];
  unavailable = resp.unavailable || 0;
  notebookLmUnavailable = resp.notebookLmUnavailable || 0;
  populateNotebookLmPicker(resp.notebookLmAccounts || []);
  notebookLmFailure = Array.isArray(resp.notebookLmUnavailableDetails)
    ? resp.notebookLmUnavailableDetails.find(item => item?.reason)?.reason || ""
    : "";
  groups = groupAccounts(discovered);
  populatePickers();
  if (Number.isInteger(resp.concurrency)) el("concurrency").value = String(resp.concurrency);
  updateSelection();
  if (resp.state && (resp.state.running || Object.keys(resp.state.accounts || {}).length)) renderState(resp.state);
  else {
    el("list").replaceChildren();
    el("bar").hidden = true;
    el("pickers").hidden = el("actions").hidden = false;
    el("background-note").hidden = true;
    el("status").textContent = groups.length ? "Ready to sync"
      : notebookLmAccounts.length ? "NotebookLM connected" : "No accounts yet";
    el("report").textContent = groups.length
      ? groups.length + (groups.length === 1 ? " AI account connected" : " AI accounts connected")
      : notebookLmAccounts.length
        ? notebookLmAccounts.length + (notebookLmAccounts.length === 1 ? " NotebookLM tab available" : " NotebookLM tabs available")
        : "Open a signed-in NotebookLM tab, enable Incognito access for this extension if needed, then refresh." +
          (notebookLmFailure ? "\nNotebookLM detection: " + notebookLmFailure : "");
    busy(false);
  }
}
async function startJob(type) {
  busy(true);
  const selectedKeys = selection().flatMap(g => g.entries.map(a => a.key));
  const concurrency = readConcurrency();
  try {
    const resp = await chrome.runtime.sendMessage({ type, selectedKeys, concurrency });
    if (!resp?.ok) throw Error(resp?.error || "Could not start sync");
    if (!resp.state) throw Error("Missing sync status");
    renderState(resp.state);
  } catch (err) {
    el("status").textContent = "Sync stopped";
    el("report").textContent = "Stopped · " + (err?.message || "account unavailable or unknown response.");
    busy(!groups.length);
  }
}
el("toggle").onclick = () => {
  const clear = selection().length > 0;
  for (const id of pickers) if (!el(id).disabled) el(id).value = clear ? "skip" : allValue(id);
  updateSelection();
  busy(false);
};
for (const id of pickers) el(id).onchange = () => {
  updateSelection();
  busy(false);
};
el("concurrency").onchange = () => {
  chrome.runtime.sendMessage({ type: "set-concurrency", concurrency: readConcurrency() }).catch(() => {});
};
el("sync").onclick = () => startJob("start");
el("resume").onclick = () => startJob("resume");
el("memory").onclick = () => startJob("memory");
el("notebooklm-account").onchange = () => busy(false);
el("session").onclick = async () => {
  const notebook = notebookSelection();
  if (!notebook) return;
  busy(true);
  el("status").textContent = "NotebookLM session";
  el("report").textContent = "Capturing the selected NotebookLM tab session…";
  try {
    const resp = await chrome.runtime.sendMessage({ type: "capture-session", selected: notebook.key });
    if (!resp?.ok) throw Error(resp?.error || "NotebookLM session capture failed");
    const context = resp.incognito ? "Incognito" : "Brave";
    el("report").textContent = "NotebookLM session saved · " + context + " · " +
      resp.account.slice(-6) + " · " + resp.cookieCount + " cookies → keyring";
  } catch (err) {
    el("report").textContent = "Session failed · " + (err?.message || "unknown error");
  } finally {
    busy(false);
  }
};
chrome.runtime.onMessage.addListener(msg => {
  if (msg?.type === "nb-state") renderState(msg.state);
});
async function loadNotebookStatus() {
  try {
    const s = await chrome.runtime.sendMessage({ type: "nblm-status" });
    if (s?.ok && Number.isInteger(s.noteCount) && Number.isInteger(s.sourceCount)) {
      el("nblm").textContent = "NotebookLM · " + s.noteCount + "/" + (s.maxNotes || 500) + " notes · " +
        s.sourceCount + "/" + (s.maxSources || 50) + " sources";
      el("nblm").title = [s.title, s.updatedAt ? "As of " + new Date(s.updatedAt).toLocaleString() : ""]
        .filter(Boolean).join(" · ");
      return;
    }
  } catch {
    // Capacity is optional when offline.
  }
  el("nblm").textContent = "NotebookLM · not published yet";
}
async function reload() {
  busy(true);
  el("status").textContent = "Checking tabs…";
  el("report").textContent = "";
  try {
    await refresh();
  } catch {
    el("status").textContent = "Couldn’t load accounts";
    el("report").textContent = "Check your open tabs and refresh.";
    el("refresh").disabled = false;
  }
  await loadNotebookStatus();
}
el("refresh").onclick = reload;
reload();


el("master").onclick = async () => {
  const notebook = notebookSelection();
  const btn = el("master");
  const out = el("master-status");
  btn.disabled = true;
  btn.textContent = "Saving Master Token…";
  out.style.color = "#e5c07b";
  out.textContent = "Reading oauth_token cookie and saving to keyring…";
  try {
    const resp = await chrome.runtime.sendMessage({
      type: "capture-master-token",
      selected: notebook ? notebook.key : undefined,
    });
    if (!resp?.ok) throw Error(resp?.error || "Master Token capture failed");
    out.style.color = "#6ee7b7";
    out.textContent = "Saved Master Token · " + resp.email + " · " + resp.minted + " fresh cookies";
    btn.textContent = "Master Token saved";
  } catch (err) {
    out.style.color = "#f87171";
    out.textContent = "Error: " + (err?.message || "Master Token capture failed");
    btn.textContent = "Save Master Token";
  } finally {
    btn.disabled = false;
  }
};
