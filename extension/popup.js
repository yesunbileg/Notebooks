if (typeof chrome !== "undefined" && chrome.runtime?.getManifest && document.getElementById("version")) {
  document.getElementById("version").textContent = "v" + chrome.runtime.getManifest().version;
}
const el = id => document.getElementById(id);
let discovered = [],
  unavailable = 0;
function busy(v) {
  el("sync").disabled =
    el("resume").disabled =
    el("memory").disabled =
    el("session").disabled =
    el("accounts").disabled =
    el("concurrency").disabled =
      v;
}
function capabilityNote(e) {
  const caps = e?.capabilities;
  if (!caps) return "";
  const missing = [];
  if (caps.memory === false) missing.push("no mem");
  if (caps.fileBytes === false) missing.push("text only");
  return missing.length ? " · " + missing.join(", ") : "";
}
const description = e =>
  (e.providerName || e.service) +
  " · " +
  (e.label ? e.label + " (" + e.account.slice(0, 8) + ")" : e.account) +
  " · " +
  e.tabCount +
  (e.tabCount === 1 ? " tab" : " tabs") +
  capabilityNote(e);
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
  if (state.running) {
    const t = state.totals || {};
    el("report").textContent =
      (state.mode === "memory" ? "Memory" : state.mode === "resume" ? "Resuming" : "Syncing") +
      " · Accounts " +
      finishedAcc +
      "/" +
      totalAcc +
      " (parallel " +
      (state.concurrency || 4) +
      ")" +
      (state.mode !== "memory"
        ? "\nnew " +
          (t.new || 0) +
          " · changed " +
          (t.changed || 0) +
          " · skipped " +
          (t.skipped || 0) +
          " · files " +
          (t.filesVerified || 0) +
          " · metadata only " + (t.filesPending || 0)
        : "");
  } else if (state.message) el("report").textContent = state.message;
  const list = el("list");
  list.replaceChildren();
  for (const a of Object.values(state.accounts || {})) {
    const row = document.createElement("div");
    row.className = "acc " + (a.status || "queued");
    const left = document.createElement("div");
    left.className = "name";
    left.textContent = a.service + " · " + (a.label ? a.label.split("@")[0] : a.account.slice(0, 8));
    if (a.error) {
      const err = document.createElement("div");
      err.className = "err";
      err.textContent = a.error;
      left.appendChild(err);
    }
    const st = document.createElement("div");
    st.className = "st";
    if (a.status === "done") st.textContent = a.total ? "✓ " + a.done + "/" + a.total : "✓";
    else if (a.status === "error") st.textContent = "✗" + (a.total ? " " + a.done + "/" + a.total : "");
    else if (a.status === "running") st.textContent = a.total ? a.done + "/" + a.total : "…";
    else if (a.status === "cancelled") st.textContent = "stopped";
    else if (a.status === "unsupported") st.textContent = "n/a";
    else st.textContent = "queued";
    row.append(left, st);
    list.appendChild(row);
  }
  busy(!!state.running || !discovered.length);
}
async function refresh() {
  const selected = el("accounts").value;
  const resp = await chrome.runtime.sendMessage({ type: "refresh" });
  if (!resp?.ok) throw Error(resp?.error || "Account discovery failed");
  discovered = resp.accounts || [];
  unavailable = resp.unavailable || 0;
  el("accounts").replaceChildren(new Option("All (" + discovered.length + ")", ""));
  for (const entry of discovered) {
    const opt = new Option(description(entry), entry.key);
    opt.title = entry.account;
    el("accounts").add(opt);
  }
  if (discovered.some(a => a.key === selected)) el("accounts").value = selected;
  el("sync").textContent = el("accounts").value ? "Sync" : "All";
  if (Number.isInteger(resp.concurrency)) el("concurrency").value = String(resp.concurrency);
  showIcon();
  if (resp.state && (resp.state.running || Object.keys(resp.state.accounts || {}).length)) renderState(resp.state);
  else {
    el("report").textContent = discovered.length
      ? "Ready · " +
        discovered.length +
        " distinct accounts" +
        (unavailable ? " · " + unavailable + " tabs unavailable" : "")
      : "Open signed-in AI tabs in any Brave container.";
    busy(!discovered.length);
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
    renderState(resp.state);
  } catch (err) {
    el("report").textContent = "Stopped · " + (err?.message || "account unavailable or unknown response.");
    busy(!discovered.length);
  }
}
el("accounts").onchange = () => {
  showIcon();
  el("sync").textContent = el("accounts").value ? "Sync" : "All";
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
  el("session").disabled = true;
  el("report").textContent = "Capturing Google session…";
  try {
    const resp = await chrome.runtime.sendMessage({ type: "capture-session", selected: el("accounts").value });
    if (!resp?.ok) throw Error(resp?.error || "Session capture failed");
    el("report").textContent = "Session saved · " + resp.account.slice(0, 8) + "… (" + resp.cookieCount + " cookies → keyring)";
  } catch (err) {
    el("report").textContent = "Session failed · " + (err?.message || "unknown error");
  } finally {
    el("session").disabled = false;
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
      el("nblm").textContent =
        "NotebookLM" +
        (s.title ? " (" + s.title + ")" : "") +
        ": " +
        s.sourceCount +
        "/" +
        max +
        " sources (" +
        free +
        " free, " +
        usable +
        " usable)" +
        (s.live ? "" : " · cached");
      return;
    }
    el("nblm").textContent = "NotebookLM: capacity unavailable offline";
  } catch {}
}
(async () => {
  busy(true);
  try {
    await refresh();
  } catch {
    el("report").textContent = "Account discovery failed.";
    busy(true);
  }
  loadNotebookStatus();
})();
