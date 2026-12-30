import assert from "node:assert/strict";
import test from "node:test";
import { parseNotebookHtml, parseDocsHtml, createKeyringSession } from "../session.mjs";

const ACCT = "100000000000000000001";
const DOC_ID = "1abcDEF_ghiJKL-mnoPQR_stu";

test("parseNotebookHtml validates account and extracts WIZ_global_data tokens", () => {
  const html = `<script>window.WIZ_global_data = {"S06Grb":"${ACCT}","W3Yyqf":"${ACCT}","SNlM0e":"csrf_tok","cfb2h":"boq_build","FdrFJe":"123456"};</script>`;
  const res = parseNotebookHtml(html, ACCT);
  assert.equal(res.S06Grb, ACCT);
  assert.equal(res.SNlM0e, "csrf_tok");
  assert.equal(res.cfb2h, "boq_build");
  assert.equal(res.FdrFJe, "123456");
  assert.throws(() => parseNotebookHtml(html, "100000000000000000002"), /mismatch/);
});

test("parseDocsHtml validates docs-pid, parses DOCS_modelChunk, and builds saveUrl", () => {
  const html = `<script>
    var _docs_flag_initialData = {"docs-pid":"${ACCT}","docs-sid":"sid_xyz","info_params":{"token":"AC4w5V:123"}};
    DOCS_modelChunk = [{"revision":0,"parts":[{"commands":[{"ty":"is","ibi":1,"s":""}]}]}];
  </script>`;
  const res = parseDocsHtml(html, DOC_ID, ACCT);
  assert.equal(res.id, DOC_ID);
  assert.equal(res["docs-pid"], ACCT);
  assert.equal(res.chunks.length, 1);
  const u = new URL(res.saveUrl);
  assert.equal(u.origin, "https://docs.google.com");
  assert.equal(u.pathname, `/document/d/${DOC_ID}/save`);
  assert.equal(u.searchParams.get("token"), "AC4w5V:123");
  assert.equal(u.searchParams.get("sid"), "sid_xyz");
  assert.throws(() => parseDocsHtml(html, DOC_ID, "100000000000000000002"), /mismatch/);
});

test("createKeyringSession injects cookies, rotates Set-Cookie in memory, and blocks foreign origins", async () => {
  let seenCookie = "";
  const mockFetch = async (url, init) => {
    seenCookie = new Headers(init.headers).get("cookie");
    if (String(url).includes("notebook.google.com")) {
      return new Response(
        `<script>window.WIZ_global_data = {"S06Grb":"${ACCT}","W3Yyqf":"${ACCT}","SNlM0e":"tok","cfb2h":"b1","FdrFJe":"f1"};</script>`,
        { status: 200, headers: { "set-cookie": "__Secure-1PSIDTS=rotated_val; Path=/; Secure" } },
      );
    }
    return new Response("ok", { status: 200 });
  };
  const s = createKeyringSession({
    account: ACCT,
    cookieHeader: "SID=abc; __Secure-1PSIDTS=old_val",
    fetchImpl: mockFetch,
    persistRotated: false,
  });
  const nb = await s.notebook(ACCT);
  assert.equal(nb.S06Grb, ACCT);
  assert.match(seenCookie, /SID=abc/);
  await s.request("https://docs.google.com/document/u/0/create", { method: "GET" });
  assert.match(seenCookie, /__Secure-1PSIDTS=rotated_val/);
  await assert.rejects(
    s.request("https://evil.example/document/u/0/create", { method: "GET" }),
    /Invalid Google request/,
  );
});
