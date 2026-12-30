if (typeof chrome !== "undefined" && chrome.runtime?.getManifest && document.getElementById("version")) {
  document.getElementById("version").textContent = "v" + chrome.runtime.getManifest().version;
}
const el = id => document.getElementById(id);
let discovered = [],
  unavailable = 0;
const selectedAccount = () => discovered.find(a => a.key === el("accounts").value);
function busy(locked) {
  const entry = selectedAccount();
  const disabled = locked || !discovered.length;
  for (const id of ["sync", "resume", "accounts", "concurrency"]) el(id).disabled = disabled;
  el("refresh").disabled = locked;
  el("memory").disabled = disabled || (entry ? entry.capabilities?.memory === false
    : discovered.every(a => a.capabilities?.memory === false));
  el("session").disabled = disabled || !["gemini", "ai_studio"].includes(entry?.service);
}
function updateSelection() {
  const entry = selectedAccount();
  showIcon();
  el("action").textContent = entry ? "Sync account" : "Sync all accounts";
  const hints = [];
  if (entry?.capabilities?.memory === false) hints.push("Memory unavailable");
  if (entry?.capabilities?.fileBytes === false) hints.push("Text and file details only");
  if (unavailable) hints.push(unavailable + (unavailable === 1 ? " tab unavailable" : " tabs unavailable"));
  el("hint").textContent = hints.join(" · ");
}
const description = e =>
  (e.providerName || e.service) + " · " + (e.label || e.account) +
  (e.label ? " (" + e.account.slice(-6) + ")" : "") +
  " · " + e.tabCount + (e.tabCount === 1 ? " tab" : " tabs");
function showIcon() {
  const img = el("provider-icon"),
    icon = discovered.find(a => a.key === el("accounts").value)?.icon || "";
  img.hidden = !icon;
  if (icon) img.src = icon;
  else img.removeAttribute("src");
}
function renderState(state) {
  if (!state) return;
  if (Number.isInteger(state.concurrency) && document.activeElement !== el("concurrency"))
    el("concurrency").value = String(state.concurrency);
  const totalAcc = state.totalAccounts || 0,
    finishedAcc = (state.doneAccounts || 0) + (state.failedAccounts || 0) + (state.skippedAccounts || 0);
  el("bar").max = totalAcc || 1;
  el("bar").value = finishedAcc;
  el("actions").hidden = !!state.running;
  el("background-note").hidden = !state.running;
  el("bar").hidden = !state.running || !totalAcc;
  const t = state.totals || {};
  if (state.running) {
    el("status").textContent = state.mode === "memory" ? "Syncing memory" :
      state.mode === "resume" ? "Resuming sync" : "Syncing chats";
    el("report").textContent = totalAcc
      ? finishedAcc + " of " + totalAcc + (totalAcc === 1 ? " account processed" : " accounts processed") +
        (state.mode !== "memory" ? "\n" + (t.new || 0) + " new · " + (t.changed || 0) + " updated" : "") +
        (t.filesPending ? " · metadata only " + t.filesPending : "")
      : "Preparing accounts…";
  } else if (state.message) {
    const failed = state.failedAccounts || state.message.startsWith("Stopped");
    el("status").textContent = failed ? "Needs attention" : "Sync complete";
    el("report").textContent = state.failedAccounts ? state.failedAccounts +
      (state.failedAccounts === 1 ? " account needs a retry." : " accounts need a retry.") +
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
    const name = discovered.find(d => d.service === a.service)?.providerName || a.service;
    left.textContent = name + " · " + (a.label || a.account);
    if (a.error) {
      const err = document.createElement("div");
      err.className = "err";
      err.textContent = a.error;
      left.appendChild(err);
    }
    const st = document.createElement("div");
    st.className = "st";
    if (a.status === "done") st.textContent = a.total ? "✓ " + a.done + "/" + a.total : "✓";
    else if (a.status === "error") st.textContent = "Failed" + (a.total ? " " + a.done + "/" + a.total : "");
    else if (a.status === "running") st.textContent = a.total ? a.done + "/" + a.total : "…";
    else if (a.status === "cancelled") st.textContent = "stopped";
    else if (a.status === "unsupported") st.textContent = "Unavailable";
    else st.textContent = "queued";
    row.append(left, st);
    list.appendChild(row);
  }
  busy(!!state.running);
}
async function refresh() {
  const selected = el("accounts").value;
  const resp = await chrome.runtime.sendMessage({ type: "refresh" });
  if (!resp?.ok) throw Error(resp?.error || "Account discovery failed");
  discovered = resp.accounts || [];
  unavailable = resp.unavailable || 0;
  el("accounts").replaceChildren(new Option(discovered.length ? "All accounts (" + discovered.length + ")" : "No accounts found", ""));
  for (const entry of discovered) {
    const opt = new Option(description(entry), entry.key);
    opt.title = entry.account;
    el("accounts").add(opt);
  }
  if (discovered.some(a => a.key === selected)) el("accounts").value = selected;
  if (Number.isInteger(resp.concurrency)) el("concurrency").value = String(resp.concurrency);
  updateSelection();
  if (resp.state && (resp.state.running || Object.keys(resp.state.accounts || {}).length)) renderState(resp.state);
  else {
    el("list").replaceChildren();
    el("bar").hidden = true;
    el("actions").hidden = false;
    el("background-note").hidden = true;
    el("status").textContent = discovered.length ? "Ready to sync" : "No accounts yet";
    el("report").textContent = discovered.length
      ? discovered.length + (discovered.length === 1 ? " account connected" : " accounts connected")
      : "Open a signed-in AI tab, then refresh accounts.";
    busy(false);
  }
}
async function startJob(type) {
  busy(true);
  const selected = el("accounts").value;
  const concurrency = Math.max(1, Math.min(16, Math.floor(Number(el("concurrency").value) || 4)));
  el("concurrency").value = String(concurrency);
  try {
    const resp = await chrome.runtime.sendMessage({ type, selected, concurrency });
    if (!resp?.ok) throw Error(resp?.error || "Could not start sync");
    if (!resp.state) throw Error("Missing sync status");
    renderState(resp.state);
  } catch (err) {
    el("status").textContent = "Sync stopped";
    el("report").textContent = "Stopped · " + (err?.message || "account unavailable or unknown response.");
    busy(!discovered.length);
  }
}
el("accounts").onchange = () => {
  updateSelection();
  busy(false);
};
el("concurrency").onchange = () => {
  const c = Math.max(1, Math.min(16, Math.floor(Number(el("concurrency").value) || 4)));
  el("concurrency").value = String(c);
  chrome.runtime.sendMessage({ type: "set-concurrency", concurrency: c }).catch(() => {});
};
el("sync").onclick = () => startJob("start");
el("resume").onclick = () => startJob("resume");
el("memory").onclick = () => startJob("memory");
el("session").onclick = async () => {
  busy(true);
  el("status").textContent = "Google session";
  el("report").textContent = "Capturing Google session…";
  try {
    const resp = await chrome.runtime.sendMessage({ type: "capture-session", selected: el("accounts").value });
    if (!resp?.ok) throw Error(resp?.error || "Session capture failed");
    el("report").textContent = "Session saved · " + resp.account.slice(0, 8) + "… (" + resp.cookieCount + " cookies → keyring)";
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
    if (s?.ok && Number.isInteger(s.sourceCount)) {
      const max = Number.isInteger(s.maxSources) ? s.maxSources : 50;
      const free = Number.isInteger(s.freeSlots) ? s.freeSlots : Math.max(0, max - s.sourceCount);
      const usable = Number.isInteger(s.usableSlots) ? s.usableSlots : Math.max(0, free - 2);
      el("nblm").textContent = "NotebookLM · " + s.sourceCount + "/" + max +
        " sources · " + usable + " usable" + (s.live ? "" : " · cached");
      el("nblm").title = [s.title, free + " free slots"].filter(Boolean).join(" · ");
      return;
    }
  } catch {
    // Capacity is optional when offline.
  }
  el("nblm").textContent = "NotebookLM capacity unavailable";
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
