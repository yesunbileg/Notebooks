// One recorded-shape fixture per web adapter; its normalized output is compared with a
// committed snapshot. After an intended change: UPDATE_SNAPSHOTS=1 node --test tests/snapshots.mjs
import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";

const UUID = n => `${n}0000000-0000-4000-8000-000000000000`.slice(-36);
const ORG = UUID("a");
const CHAT = UUID("c");
const GOOGLE = "123456789012345678901";
const AT = "2026-12-27T08:59:00.000Z";
const SECONDS = 1798361940;

const json = body => ({
  ok: true,
  status: 200,
  headers: { get: name => (name === "content-type" ? "application/json" : null) },
  json: async () => body,
  text: async () => body,
});

/** The first route whose key appears in the URL answers. */
const router = routes => async url => {
  const found = Object.entries(routes).find(([part]) => String(url).includes(part));
  if (!found) throw Error("fixture has no route for " + url);
  return json(found[1]);
};

function claude(platform) {
  const origin = "https://claude.ai";
  const message = (uuid, sender, parent, content) => ({
    uuid, sender, parent_message_uuid: parent, created_at: AT, content, files: [], attachments: [],
  });
  return {
    globals: {
      location: { origin },
      window: {},
      performance: {
        getEntriesByType: () => [
          { name: `${origin}/edge-api/bootstrap/${ORG}/app_start` },
          { name: `${origin}/api/organizations/${ORG}/chat_conversations_v2?limit=30` },
        ],
      },
      fetch: router({
        "app_start": { account: { uuid: UUID("u"), email_address: "me@gmail.com", memberships: [{ organization: { uuid: ORG } }] } },
        "list-files": { success: true, files_metadata: [] },
        "chat_conversations/": {
          uuid: CHAT,
          name: platform,
          chat_messages: [
            message("m1", "human", null, [{ type: "text", text: "Сайн уу" }]),
            message("m2", "assistant", "m1", [{ type: "thinking" }, { type: "tool_use" }, { type: "text", text: "Сайн" }]),
          ],
        },
      }),
    },
    id: CHAT,
  };
}

const session = { accessToken: "t", account: { id: "acct" }, user: { id: "user", email: "me@gmail.com" } };
const chatgptSite = routes => ({ location: { origin: "https://chatgpt.com" }, window: {}, fetch: router({ "/api/auth/session": session, ...routes }) });

const FIXTURES = {
  claude: claude("claude"),
  claude_duet: claude("claude_duet"),
  gemini: {
    globals: {
      location: { origin: "https://gemini.google.com", pathname: "/app" },
      window: { WIZ_global_data: { S06Grb: GOOGLE, W3Yyqf: GOOGLE, oPEP7c: "me@gmail.com", SNlM0e: "x", cfb2h: "b", FdrFJe: "s" } },
      fetch: router({
        batchexecute:
          ")]}'\n" +
          JSON.stringify([["wrb.fr", "hNvQHb", JSON.stringify([[[["c_1", "r_1"], null, [["Асуулт"]], [[["rc_1", ["Хариулт"]]]], [SECONDS, 0]]], null])]]),
      }),
    },
    id: { id: "c_1", title: "gemini" },
  },
  ai_studio: {
    globals: {
      location: { origin: "https://aistudio.google.com" },
      document: {
        cookie: "SAPISID=fixture",
        scripts: [{ textContent: `{"S06Grb":"${GOOGLE}","W3Yyqf":"${GOOGLE}","oPEP7c":"me@gmail.com","WIu0Nc":"AIza${"a".repeat(35)}"}` }],
      },
      fetch: router({
        ResolveDriveResource: [(() => {
          const chunk = (text, role) => Object.assign(Array(33).fill(null), { 0: text, 8: role, 32: [SECONDS, 0] });
          return Object.assign(Array(14).fill(null), {
            0: "prompts/p1",
            3: [null, null, "models/fixture"],
            4: ["ai_studio"],
            13: [[chunk("Prompt", "user"), chunk("Answer", "model")]],
          });
        })()],
      }),
    },
    id: { id: "prompts/p1", title: "ai_studio" },
  },
  chatgpt: {
    globals: chatgptSite({
      "/accounts/check": { accounts: { a: { account: { account_id: "acct", is_deactivated: false } } } },
      "/backend-api/conversation/": {
        conversation_id: CHAT,
        title: "chatgpt",
        mapping: {
          root: { id: "root", parent: null, children: ["q"] },
          q: {
            id: "q", parent: "root", children: ["a"],
            message: { id: "q", author: { role: "user" }, create_time: SECONDS, content: { content_type: "text", parts: ["Hello"] } },
          },
          a: {
            id: "a", parent: "q", children: [],
            message: {
              id: "a", author: { role: "assistant" }, create_time: SECONDS + 1, metadata: { model_slug: "fixture" },
              content: { content_type: "text", parts: ["Hi"] },
            },
          },
        },
      },
    }),
    id: CHAT,
  },
  chatgpt_codex: {
    globals: chatgptSite({
      "/wham/accounts/check": { accounts: [{ id: "acct" }] },
      "/wham/tasks/task_1": {
        id: "task_1",
        title: "codex web",
        turns: [
          { id: "t1", role: "user", text: "Fix", created_at: SECONDS },
          { id: "t2", role: "assistant", output_items: [{ text: "Fixed" }], created_at: SECONDS },
        ],
      },
    }),
    id: "task_1",
  },
  chatgpt_dots: {
    globals: chatgptSite({
      "/accounts/check": { accounts: { acct: {} } },
      "/backend-api/dots/dot_1": { id: "dot_1", title: "dots", messages: [{ id: "d1", role: "user", text: "Hey", created_at: SECONDS }] },
    }),
    id: "dot_1",
  },
};

for (const [name, fixture] of Object.entries(FIXTURES)) {
  test(name + " output matches its snapshot", async () => {
    const source = fs.readFileSync(new URL(`../extension/${name}.js`, import.meta.url), "utf8");
    const adapter = new Function(...Object.keys(fixture.globals), source + "\nreturn " + name + ";")(...Object.values(fixture.globals));
    const account = await adapter("identify", null, null);
    const output = JSON.stringify(await adapter("read", account, fixture.id), null, 2) + "\n";
    const snapshot = new URL(`snapshots/${name}.json`, import.meta.url);
    if (process.env.UPDATE_SNAPSHOTS) {
      fs.mkdirSync(new URL("snapshots/", import.meta.url), { recursive: true });
      fs.writeFileSync(snapshot, output);
    }
    assert.equal(output, fs.readFileSync(snapshot, "utf8"));
  });
}
