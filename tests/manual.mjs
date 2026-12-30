import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, mkdtempSync, writeFileSync, mkdirSync, rmSync, existsSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
const run = new Function("state", "console", "return (async()=>{" +
  readFileSync(new URL("../manual.mjs", import.meta.url), "utf8") + "})();");

test("manual runner binds adapter to origin before evaluating or reading provider code", async () => {
  await assert.rejects(run({repoDir: ".", c:{url:()=>"https://claude.ai/"}, expectedService:"ai_studio"}, console), /origin mismatch/);
});

test("defer individual 403 only for the same account, without logging the response", async () => {
  const root = mkdtempSync(join(tmpdir(),"nb-manual-"));
  try {
    mkdirSync(join(root,"extension"));
    writeFileSync(join(root,"extension","chatgpt.js"),"async function test(){}");
    const blockedFile = join(root,"blocked.json");
    const state = {repoDir:root, blockedFile, expectedAccount:"a", c:{url:()=>"https://chatgpt.com/"}};
    const log = { log() {} };
    for (const [op, identity, expected] of [["read","a",false],["file","b",false],["file","a",true]]) {
      writeFileSync(join(root,"extension","sync.js"),"async ({invoke})=>{await invoke('read','a','chat');" +
        (op==="file" ? "await invoke('file','a',{cid:'chat',id:'asset'});" : "") + "}");
      let checks=0;
      state.c.evaluate = async code => {
        if (code.includes('"identify"')) return ++checks===1 ? "a" : identity;
        if (op==="file" && code.includes('"read"')) return {};
        throw Error("api-http:403:/backend-api/files/download private-detail");
      };
      if (expected) await run(state,log);
      else await assert.rejects(run(state,log), /Selected account changed|api-http:403/);
      assert.equal(existsSync(blockedFile),expected);
    }
    const record=JSON.parse(readFileSync(blockedFile,"utf8")).chat;
    assert.equal(record.error,"api-http:403");
    assert.equal(record.file_id,"asset");
  } finally {
    rmSync(root,{recursive:true,force:true});
  }
});
