// NotebookLM is its own account source. Never infer its identity from Gemini or AI Studio.
function isNotebookLmAccountId(value) {
  return typeof value === "string" &&
    value.length === 21 &&
    [...value].every(char => char >= "0" && char <= "9");
}

function notebookLmPageIdentity() {
  // chrome.scripting serializes this function without its module scope,
  // so every dependency must be inside this function.
  const data = window.WIZ_global_data;
  const account = data?.S06Grb;
  const valid = typeof account === "string" &&
    account.length === 21 &&
    [...account].every(char => char >= "0" && char <= "9");
  if (!valid || data?.W3Yyqf !== account) {
    throw Error("NotebookLM account identity is unavailable or unverified");
  }
  return account;
}

async function discoverNotebookLmAccounts(tabs, readIdentity) {
  const accounts = new Map();
  const unavailable = [];
  for (const tab of tabs || []) {
    let url;
    try {
      url = new URL(tab.url);
    } catch {
      continue;
    }
    if (url.protocol !== "https:" || url.hostname !== "notebook.google.com" || !Number.isInteger(tab.id)) {
      continue;
    }
    try {
      const account = await readIdentity(tab);
      if (!isNotebookLmAccountId(account)) {
        throw Error("NotebookLM account identity is invalid");
      }
      const storeId = typeof tab.cookieStoreId === "string" && tab.cookieStoreId
        ? tab.cookieStoreId
        : (tab.incognito ? "incognito" : "regular");
      const pathParts = url.pathname.split("/").filter(Boolean);
      const notebookId = pathParts[0] === "notebook" &&
        typeof pathParts[1] === "string" &&
        pathParts[1].length === 36
        ? pathParts[1]
        : "";
      // One selectable entry per actual browser tab. Two tabs with the same
      // Google account may point at different notebooks or browser contexts.
      const key = "notebooklm:" + account + ":" + storeId + ":tab:" + tab.id;
      const title = typeof tab.title === "string" && tab.title.trim()
        ? tab.title.trim()
        : "NotebookLM tab";
      accounts.set(key, {
        key,
        account,
        label: title + (notebookId ? " · " + notebookId.slice(0, 8) : "") +
          (tab.incognito ? " · Incognito" : " · Brave") + " · tab " + tab.id,
        incognito: tab.incognito === true,
        cookieStoreId: tab.cookieStoreId || "",
        notebookId,
        tabTitle: title,
        tabUrl: tab.url,
        tabId: tab.id,
        tabs: [tab],
      });
    } catch (error) {
      // Keep only the safe error message; never expose page data or cookies.
      const reason = String(error?.message || error || "NotebookLM identity unavailable").slice(0, 180);
      unavailable.push({ id: tab.id, incognito: tab.incognito === true, reason });
    }
  }
  return { accounts, unavailable };
}

async function captureNotebookLmSession({
  selected,
  accounts,
  readIdentity,
  getCookieStores,
  getCookies,
  storeSession,
}) {
  if (typeof selected !== "string" || !selected.startsWith("notebooklm:")) {
    throw Error("Select a NotebookLM tab first");
  }
  const target = accounts.get(selected);
  if (!target || !isNotebookLmAccountId(target.account) || !Number.isInteger(target.tabId)) {
    throw Error("The selected NotebookLM tab is no longer available; refresh the list");
  }
  const tab = target.tabs.find(candidate => candidate.id === target.tabId);
  if (!tab) throw Error("The selected NotebookLM tab is no longer available; refresh the list");
  let currentAccount;
  try {
    currentAccount = await readIdentity(tab);
  } catch (error) {
    throw Error("Could not verify selected NotebookLM tab: " + String(error?.message || error).slice(0, 140));
  }
  if (currentAccount !== target.account) {
    throw Error("The selected NotebookLM tab changed Google accounts; refusing to capture another tab");
  }

  let storeId = tab.cookieStoreId || "";
  if (!storeId && typeof getCookieStores === "function") {
    storeId = (await getCookieStores())?.find(store => store.tabIds?.includes(tab.id))?.id || "";
  }
  if (tab.incognito && !storeId) {
    throw Error("Could not identify this Incognito cookie store; refusing to use regular cookies");
  }

  const options = { url: "https://notebook.google.com/", ...(storeId ? { storeId } : {}) };
  const cookies = await getCookies(options);
  const merged = new Map();
  for (const cookie of cookies || []) {
    if (!cookie?.name || typeof cookie.value !== "string" || !cookie.value.length) continue;
    const domain = String(cookie.domain || "");
    if (!merged.has(cookie.name) || domain === "notebook.google.com") {
      merged.set(cookie.name, cookie.value);
    }
  }
  if (!merged.has("SID") && !merged.has("__Secure-1PSID")) {
    throw Error("Selected NotebookLM tab's cookie store has no active Google authentication");
  }

  const header = [...merged.entries()].map(([name, value]) => name + "=" + value).join("; ");
  const result = await storeSession({ account: target.account, cookies: header });
  if (!result?.ok) throw Error(result?.error || "Keyring store failed");
  return {
    account: target.account,
    service: "notebooklm",
    incognito: target.incognito,
    cookieCount: merged.size,
    tabId: target.tabId,
    notebookId: target.notebookId,
    tabTitle: target.tabTitle,
  };
}

({ isNotebookLmAccountId, notebookLmPageIdentity, discoverNotebookLmAccounts, captureNotebookLmSession });
