// What the web adapters used to drop or garble, against canned provider answers.
import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";

const load = (file, name, origin, fetch, extra = {}) =>
  vm.runInNewContext("(" + fs.readFileSync(new URL("../extension/" + file, import.meta.url), "utf8") + ")", {
    fetch, window: {}, location: { origin, pathname: "/" }, URL, URLSearchParams, AbortSignal, Date, Math,
    setTimeout, clearTimeout, crypto: globalThis.crypto, TextEncoder, ...extra,
  });
const reply = (body, text) => ({
  ok: true, status: 200, headers: { get: () => "application/json" },
  json: async () => body, text: async () => text ?? JSON.stringify(body),
});

test("ChatGPT citation markers become links and the memory summary is read", async () => {
  const cite = "\uE200cite\uE202turn0search0\uE201";
  const lost = "\uE200cite\uE202turn0search9\uE201";
  const entity = "\uE200entity\uE202[\"company\",\"OpenAI\"]\uE201";
  const chatgpt = load("chatgpt.js", "chatgpt", "https://chatgpt.com", async input => {
    const url = new URL(String(input), "https://chatgpt.com");
    if (url.pathname === "/api/auth/session") return reply({ accessToken: "x", account: { id: "acct" }, user: { id: "u" } });
    if (url.pathname.includes("accounts/check"))
      return reply({ accounts: { a: { account: { account_id: "acct", is_deactivated: false } } } });
    if (url.pathname.endsWith("summary/stream"))
      return reply(null, 'event: done\ndata: {"sections":[{"title":"Work","description":"Writes Rust"}]}\n\n');
    if (url.pathname.endsWith("memories")) return reply({ memories: [] });
    if (url.pathname.endsWith("user_system_messages")) return reply({ about_user_message: "", about_model_message: "" });
    return reply({ conversation_id: "c1", title: "t", mapping: { m1: { id: "m1", parent: null, children: [], message: {
      id: "m1", author: { role: "assistant" }, create_time: 1,
      content: { content_type: "text", parts: ["Answer " + cite + lost + " by " + entity] },
      metadata: { content_references: [{ matched_text: cite, items: [{ url: "https://e.org/a", attribution: "E" }] }] },
    } } } });
  });
  const chat = await chatgpt("read", "acct", "c1");
  assert.equal(chat.messages[0].text, "Answer [E](<https://e.org/a>) by OpenAI");
  const memory = await chatgpt("memory", "acct");
  assert.equal(memory.entries.memory_summary, "## Work\n\nWrites Rust");
});

test("Claude artifacts are kept as each message left them", async () => {
  const org = "11111111-1111-1111-1111-111111111111", cid = "22222222-2222-2222-2222-222222222222";
  const step = input => ({ type: "tool_use", name: "artifacts", input: { id: "r", ...input } });
  const message = (uuid, parent_message_uuid, content) =>
    ({ uuid, parent_message_uuid, sender: "assistant", created_at: "2026-01-01T00:00:00Z", content, files: [], attachments: [] });
  const claude = load("claude.js", "claude", "https://claude.ai", async input => {
    const path = new URL(String(input), "https://claude.ai").pathname;
    if (path.endsWith("app_start")) return reply({ account: { uuid: "u", memberships: [{ organization: { uuid: org } }] } });
    if (path.endsWith("list-files")) return reply({ success: true, files_metadata: [] });
    return reply({ uuid: cid, name: "n", chat_messages: [
      message("a", null, [step({ command: "create", title: "Report", type: "text/markdown", content: "alpha" })]),
      message("b", "a", [{ type: "text", text: "edited" }, step({ command: "update", old_str: "alpha", new_str: "beta" })]),
    ] });
  }, { performance: { getEntriesByType: () => [
    { name: `https://claude.ai/edge-api/bootstrap/${org}/app_start` },
    { name: `https://claude.ai/api/organizations/${org}/chat_conversations_v2?limit=30` },
  ] } });
  const chat = await claude("read", "u/" + org, cid);
  assert.equal(chat.messages[0].text, "**Artifact: Report**\n```markdown\nalpha\n```");
  assert.equal(chat.messages[1].text, "edited\n**Artifact: Report**\n```markdown\nbeta\n```");
});

test("Gemini canvas text replaces its placeholder card", async () => {
  const chip = "http://googleusercontent.com/immersive_entry_chip/0";
  const candidate = ["rc", ["Here:\n" + chip]];
  candidate[12] = { 5: { 57: [[[chip], "f1"]] } };
  candidate[30] = [["f1", null, "Doc", null, "canvas body"]];
  const frame = JSON.stringify([["wrb.fr", "hNvQHb", JSON.stringify([[[["c_1", "r_1"], null, [["question"]], [[candidate]], [1, 0]]], null])]]);
  const id = "123456789012345678901";
  const context = { S06Grb: id, W3Yyqf: id, SNlM0e: "t", cfb2h: "b", FdrFJe: "s" };
  const run = load("gemini.js", "gemini", "https://gemini.google.com", async () => reply(null, ")]}'\n" + frame), { window: { WIZ_global_data: context } });
  const chat = await run("read", id, { id: "c_1", title: "t" });
  assert.equal(chat.messages[1].text, "Here:\n**Canvas: Doc**\n~~~~\ncanvas body\n~~~~");
});

test("AI Studio thinking is withdrawn, not imported as an answer", async () => {
  const id = "123456789012345678901";
  const chunk = (text, role, thought) => {
    const c = [text];
    c[8] = role;
    if (thought) c[19] = 1;
    return c;
  };
  const prompt = ["prompts/p"];
  prompt[13] = [[chunk("q", "user"), chunk("draft", "model", true), chunk("final", "model")]];
  const script = `"S06Grb":"${id}","W3Yyqf":"${id}","WIu0Nc":"AIza${"a".repeat(35)}"`;
  const studio = load("ai_studio.js", "ai_studio", "https://aistudio.google.com", async () => reply([prompt]),
    { document: { scripts: [{ textContent: script }], cookie: "SAPISID=x" } });
  const chat = await studio("read", id, { id: "prompts/p" });
  assert.deepEqual(Array.from(chat.messages, m => m.text), ["q", "final"]);
  assert.deepEqual(Array.from(chat.retract, r => r.text), ["draft"]);
  assert.equal(chat.messages[1].parent, chat.messages[0].id);
});
