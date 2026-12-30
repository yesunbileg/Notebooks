// A session provider owns authentication. Never serialize signed requests or session data.
export function directSession({ account, authorizedFetch, notebook, document }) {
  if (!/^\d{21}$/.test(account) || [authorizedFetch, notebook, document].some((fn) => typeof fn !== "function")) {
    throw Error("Missing authenticated direct Google client");
  }
  const request = async (url, init) => {
    const u = new URL(url);
    const doc = u.origin === "https://docs.google.com";
    const create = doc && u.pathname === "/document/u/0/create";
    const save = doc && /^\/document\/d\/[\w-]{20,150}\/save$/.test(u.pathname);
    const rpc = u.origin === "https://notebook.google.com" && u.pathname === "/_/LabsTailwindUi/data/batchexecute";
    if (u.username || u.password || !(create || save || rpc) || init.method !== (create ? "GET" : "POST")) {
      throw Error("Invalid Google request");
    }
    try {
      const response = await authorizedFetch(u, { ...init, redirect: create ? "manual" : "error" }, account);
      if (response.redirected || (response.url && new URL(response.url).origin !== u.origin)) {
        throw Error();
      }
      return response;
    } catch {
      throw Error("Direct Google HTTP request failed");
    }
  };
  return Object.freeze({ account, request, notebook, document });
}
