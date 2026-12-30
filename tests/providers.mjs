import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { runInNewContext } from "node:vm";
import { webcrypto } from "node:crypto";
import assert from "node:assert/strict";
import test from "node:test";

const source = name => readFileSync(new URL("../extension/" + name, import.meta.url), "utf8");
const binary = new URL("../target/release/notebooks", import.meta.url).pathname;

function sendNative(env, data) {
  const b = Buffer.from(JSON.stringify(data));
  const n = Buffer.alloc(4);
  n.writeUInt32LE(b.length);
  const r = spawnSync(binary, ["native"], { env, input: Buffer.concat([n, b]) });
  assert.equal(r.status, 0, r.stderr?.toString());
  assert.equal(r.stdout.readUInt32LE(), r.stdout.length - 4);
  return JSON.parse(r.stdout.subarray(4));
}

function makeBlob(bytes) {
  const buf = Buffer.from(bytes);
  return {
    size: buf.length,
    async arrayBuffer() {
      return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength);
    },
    slice(start, end) {
      return makeBlob(buf.subarray(start, end));
    },
  };
}

class MockFileReader {
  readAsDataURL(blob) {
    blob
      .arrayBuffer()
      .then(ab => {
        this.result = "data:application/octet-stream;base64," + Buffer.from(ab).toString("base64");
        this.onload?.();
      })
      .catch(e => this.onerror?.(e));
  }
}

function jsonResp(body, status = 200, headers = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: {
      get(k) {
        const lower = k.toLowerCase();
        if (lower === "content-type") return headers["content-type"] ?? "application/json";
        return headers[lower] ?? null;
      },
    },
    async json() {
      return body;
    },
    async blob() {
      return makeBlob(Buffer.from(JSON.stringify(body)));
    },
  };
}

function loadAdapter(file, fnName, origin, resourceUrls, fetchImpl) {
  const win = {};
  const ctx = {
    location: { origin },
    URL,
    Date,
    Math,
    Number,
    Array,
    Object,
    Set,
    Map,
    JSON,
    Uint8Array,
    FileReader: MockFileReader,
    crypto: webcrypto,
    window: win,
    performance: {
      getEntriesByType(type) {
        return type === "resource" ? resourceUrls.map(name => ({ name })) : [];
      },
    },
    fetch: fetchImpl,
  };
  return runInNewContext(source(file) + `\n;${fnName}`, ctx);
}

const ORG_A = "11111111-1111-4111-8111-111111111111";
const ACC_A = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const ORG_B = "22222222-2222-4222-8222-222222222222";
const ACC_B = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const CID_1 = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const CID_2 = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const CID_PROJ = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const PID_1 = "ffffffff-ffff-4fff-8fff-ffffffffffff";
const IMG_1 = "99999999-9999-4999-8999-999999999999";

test("claude + claude_duet: projects, cursor pagination, branches, 429, files, memory dedup in Rust", async () => {
  const root = mkdtempSync(join(tmpdir(), "nb-providers-claude-"));
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  try {
    assert.equal(spawnSync(binary, ["setup"], { env }).status, 0);

    let asDocument = false;
    let hit429 = false;
    let activeAcc = ACC_A;
    let activeOrg = ORG_A;
    const resources = [
      `https://claude.ai/edge-api/bootstrap/${ORG_A}/app_start`,
      `https://claude.ai/api/organizations/${ORG_A}/chat_conversations_v2?limit=30&offset=0&archived=false`,
    ];

    const bigBytes = Buffer.alloc(4 * 1024 * 1024 + 128, 0x41);
    const fetchMock = async input => {
      const u = new URL(input.toString(), "https://claude.ai");
      if (u.pathname === `/edge-api/bootstrap/${ORG_A}/app_start`) {
        return jsonResp({
          account: {
            uuid: activeAcc,
            email_address: "user@example.test",
            memberships: [{ organization: { uuid: activeOrg } }],
          },
        });
      }
      if (u.pathname === "/api/account_profile") {
        return jsonResp({ conversation_preferences: "Prefer Rust", cowork_global_instructions: "Duet rule" });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/memory`) {
        return jsonResp({ memory: "Shared Claude Fact" });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/chat_conversations_v2`) {
        if (hit429) {
          hit429 = false;
          return jsonResp({ error: "rate_limited" }, 429, { "retry-after": "3" });
        }
        const platform = u.searchParams.get("platform");
        const archived = u.searchParams.get("archived");
        const starred = u.searchParams.get("starred");
        const cursor = u.searchParams.get("cursor");
        if (platform === "DUET") {
          return jsonResp({
            data: archived === "false" ? [{ uuid: CID_2, platform: "DUET" }] : [],
            has_more: false,
            next_cursor: null,
          });
        }
        if (archived === "false" && !starred && !cursor) {
          return jsonResp({ data: [{ uuid: CID_1 }], has_more: true, next_cursor: "cur-2" });
        }
        if (archived === "false" && !starred && cursor === "cur-2") {
          return jsonResp({ data: [{ uuid: CID_2 }], has_more: false, next_cursor: null });
        }
        return jsonResp({ data: [], has_more: false, next_cursor: null });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/projects`) {
        return jsonResp([{ uuid: PID_1 }]);
      }
      if (u.pathname === `/api/organizations/${ORG_A}/projects/${PID_1}/conversations_v2`) {
        return jsonResp({ data: [{ uuid: CID_PROJ }], has_more: false });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/chat_conversations/${CID_1}`) {
        return jsonResp({
          uuid: CID_1,
          name: "Branched Claude Chat",
          chat_messages: [
            {
              uuid: "m1",
              parent_message_uuid: null,
              sender: "human",
              created_at: "2026-12-28T10:00:00Z",
              truncated: false,
              content: [{ type: "text", text: "Hi" }],
              attachments: [{ extracted_content: "Attached text" }],
              files: [
                {
                  success: true,
                  file_kind: asDocument ? "document" : "image",
                  file_name: asDocument ? "upload.pdf" : "pic.png",
                  file_uuid: IMG_1,
                  size_bytes: 3,
                  created_at: "2026-12-28T10:00:00Z",
                  original_asset: { url: `/api/organizations/${ORG_A}/files/${IMG_1}/contents` },
                },
              ],
            },
            {
              uuid: "m2a",
              parent_message_uuid: "m1",
              sender: "assistant",
              created_at: "2026-12-28T10:00:01Z",
              truncated: false,
              content: [
                { type: "thinking", thinking: "hmm" },
                { type: "text", text: "Branch A" },
              ],
              attachments: [],
              files: [],
            },
            {
              uuid: "m2b",
              parent_message_uuid: "m1",
              sender: "assistant",
              created_at: "2026-12-28T10:00:02Z",
              truncated: false,
              content: [
                { type: "tool_use", name: "x" },
                { type: "tool_result", content: "ok" },
                { type: "text", text: "Branch B /mnt/user-data/outputs/big.bin" },
              ],
              attachments: [],
              files: [],
            },
          ],
        });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/conversations/${CID_1}/wiggle/list-files`) {
        return jsonResp({
          success: true,
          files_metadata: [
            { path: "/mnt/user-data/outputs/big.bin", size: bigBytes.length, created_at: "2026-12-28T10:00:02Z" },
          ],
        });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/files/${IMG_1}/contents`) {
        return {
          ok: true,
          status: 200,
          headers: { get: () => "image/png" },
          async blob() {
            return makeBlob(Buffer.from("abc"));
          },
        };
      }
      if (u.pathname === `/api/organizations/${ORG_A}/conversations/${CID_1}/wiggle/download-file`) {
        return {
          ok: true,
          status: 200,
          headers: { get: () => "application/octet-stream" },
          async blob() {
            return makeBlob(bigBytes);
          },
        };
      }
      return jsonResp({ error: "not_found" }, 404);
    };

    const claude = loadAdapter("claude.js", "claude", "https://claude.ai", resources, fetchMock);
    const duet = loadAdapter("claude_duet.js", "claude_duet", "https://claude.ai", resources, fetchMock);
    const expectedKey = `${ACC_A}/${ORG_A}`;

    assert.equal(await claude("identify"), expectedKey);
    assert.equal(await duet("identify"), expectedKey);
    assert.deepEqual([...(await claude("list", expectedKey))], [CID_1, CID_2, CID_PROJ]);
    assert.deepEqual([...(await duet("list", expectedKey))], [CID_2]);

    // Verify 429 error exposes status, code, and retryAfterMs for accounts.js backoff.
    hit429 = true;
    await assert.rejects(
      () => claude("list", expectedKey),
      err => err.status === 429 && err.code === "RATE_LIMIT" && err.retryAfterMs === 3000,
    );

    // Read chat + import into Rust
    asDocument = true;
    const pdf = await claude("read", expectedKey, CID_1);
    assert.equal(pdf.refs[0].name, "upload.pdf");
    assert.equal(pdf.refs[0].image, IMG_1);
    asDocument = false;
    const chat = await claude("read", expectedKey, CID_1);
    assert.equal(chat.messages.length, 3);
    assert.equal(chat.refs.length, 2);
    const { refs, ...chatPayload } = chat;
    assert.equal(sendNative(env, chatPayload).new, 3);

    // Small file + chunked >4MB file transfer
    const smallFile = await claude("file", expectedKey, refs[0]);
    assert.equal(smallFile.chunked, undefined);
    assert.equal(sendNative(env, smallFile).linked, 1);

    const chunkStart = await claude("file", expectedKey, refs[1]);
    assert.equal(chunkStart.chunked, true);
    const c1 = await claude("file-chunk", expectedKey, { transfer: chunkStart.transfer, offset: 0 });
    const c2 = await claude("file-chunk", expectedKey, { transfer: chunkStart.transfer, offset: 4 * 1024 * 1024 });
    assert.equal(sendNative(env, c1).ok, true);
    assert.equal(sendNative(env, c2).linked, 1);

    // Claude + Duet memory deduplication against real Rust memory.rs
    const cMem = await claude("memory", expectedKey);
    const dMem = await duet("memory", expectedKey);
    assert.equal(sendNative(env, cMem).ok, true);
    assert.equal(sendNative(env, dMem).ok, true);
    const activeMem = readFileSync(join(root, ".data/memory-1.txt"), "utf8");
    assert.equal(activeMem.split("Shared Claude Fact").length - 1, 1, "shared Claude/Duet memory must be deduplicated");
    assert.equal(activeMem.split("Prefer Rust").length, 2);
    assert.ok(activeMem.includes("Duet rule"), "Duet-only cowork instructions must be preserved");

    // Account switch must fail closed
    activeAcc = ACC_B;
    activeOrg = ORG_B;
    await assert.rejects(() => claude("list", expectedKey));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("chatgpt_codex: cursor pagination, no completed filter, no token leak, Rust import", async () => {
  const root = mkdtempSync(join(tmpdir(), "nb-providers-codex-"));
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  try {
    assert.equal(spawnSync(binary, ["setup"], { env }).status, 0);
    const SECRET_TOKEN = "eyJ.secret.never-export";
    const calledFilters = [];
    const fetchMock = async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session") {
        return jsonResp({
          accessToken: SECRET_TOKEN,
          user: { id: "user-1", email: "c@example.test" },
          account: { id: "acct-1" },
        });
      }
      if (u.pathname === "/backend-api/wham/accounts/check") {
        return jsonResp({
          default_account_id: "acct-default",
          account_ordering: ["acct-default", "acct-1"],
          accounts: [
            { id: "acct-default", is_deactivated: false },
            { id: "acct-1", is_deactivated: false },
          ],
        });
      }
      if (u.pathname === "/backend-api/wham/environments") {
        return jsonResp([{ id: "env-1", name: "Repo", instructions: "Run cargo test" }]);
      }
      if (u.pathname === "/backend-api/codex/environments") {
        return jsonResp([]);
      }
      if (u.pathname === "/backend-api/wham/tasks/list") {
        const tf = u.searchParams.get("task_filter");
        calledFilters.push(tf);
        const cursor = u.searchParams.get("cursor");
        if (tf === "current" && !cursor) return jsonResp({ items: [{ id: "task_1" }], cursor: "p2" });
        if (tf === "current" && cursor === "p2") return jsonResp({ items: [{ id: "task_2" }], cursor: null });
        if (tf === "archived") return jsonResp({ items: [{ id: "task_arch" }], cursor: null });
        return jsonResp({ items: [{ id: "task_1" }], cursor: null });
      }
      if (u.pathname === "/backend-api/codex/tasks") {
        return jsonResp({ items: [{ id: "task_legacy" }], cursor: null });
      }
      if (u.pathname === "/backend-api/wham/tasks/task_1") {
        return jsonResp({
          id: "task_1",
          title: "Fix bug",
          created_at: 1700000000,
          turns: [
            { id: "t1", role: "user", text: "Fix it", created_at: 1700000001 },
            { id: "t2", role: "assistant", output_items: [{ text: "Done" }], created_at: 1700000002 },
          ],
        });
      }
      return jsonResp({ detail: "Not found" }, 404);
    };

    const codex = loadAdapter("chatgpt_codex.js", "chatgpt_codex", "https://chatgpt.com", [], fetchMock);
    const key = "user-1/acct-1";
    assert.equal(await codex("identify"), key);
    assert.equal((await codex("account-info")).hasContent, true);
    const emptyCodex = loadAdapter("chatgpt_codex.js", "chatgpt_codex", "https://chatgpt.com", [],
      input => String(input).includes("/tasks") ? jsonResp({ items: [], cursor: null }) : fetchMock(input));
    assert.equal((await emptyCodex("account-info")).hasContent, false);
    const ids = await codex("list", key);
    assert.deepEqual([...ids].sort(), ["task_1", "task_2", "task_arch", "task_legacy"]);
    assert.ok(!calledFilters.includes("completed"), "must never use unsupported task_filter=completed");

    const mem = await codex("memory", key);
    assert.ok(!JSON.stringify(mem).includes(SECRET_TOKEN));
    assert.equal(sendNative(env, mem).ok, true);
    const activeMem = readFileSync(join(root, ".data/memory-1.txt"), "utf8");
    assert.ok(activeMem.includes("Run cargo test"));

    const task = await codex("read", key, "task_1");
    assert.ok(!JSON.stringify(task).includes(SECRET_TOKEN));
    const { refs, ...chatPayload } = task;
    assert.equal(sendNative(env, chatPayload).new, 2);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("chatgpt_dots: fails closed on 404, imports Dot instructions & chats when available, no token leak", async () => {
  const root = mkdtempSync(join(tmpdir(), "nb-providers-dots-"));
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  try {
    assert.equal(spawnSync(binary, ["setup"], { env }).status, 0);
    const SECRET_TOKEN = "eyJ.dots.never-export";
    let dotsEnabled = false;
    const fetchMock = async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session") {
        return jsonResp({
          accessToken: SECRET_TOKEN,
          user: { id: "user-d", email: "d@example.test" },
          account: { id: "acct-d" },
        });
      }
      if (u.pathname === "/backend-api/accounts/check/v4-2023-04-27") {
        return jsonResp({ account_ordering: ["acct-d"], accounts: { "acct-d": {} } });
      }
      if (u.pathname === "/backend-api/dots") {
        if (!dotsEnabled) return jsonResp({ detail: "Not found" }, 404);
        return jsonResp({ items: [{ id: "dot-1", name: "Helper", instructions: "Be terse" }], cursor: null });
      }
      if (u.pathname === "/backend-api/dots/dot-1" && dotsEnabled) {
        return jsonResp({
          id: "dot-1",
          title: "Dot Chat",
          messages: [{ id: "dm1", role: "user", text: "Hello Dot", created_at: "2026-12-28T12:00:00Z" }],
        });
      }
      return jsonResp({ detail: "Not found" }, 404);
    };

    const dots = loadAdapter("chatgpt_dots.js", "chatgpt_dots", "https://chatgpt.com", [], fetchMock);
    const key = "user-d/acct-d";
    assert.equal(await dots("identify"), key);
    await assert.rejects(() => dots("list", key), /404/);
    await assert.rejects(() => dots("memory", key), /404/);

    dotsEnabled = true;
    assert.deepEqual([...(await dots("list", key))], ["dot-1"]);
    const mem = await dots("memory", key);
    assert.ok(!JSON.stringify(mem).includes(SECRET_TOKEN));
    assert.equal(sendNative(env, mem).ok, true);
    const activeMem = readFileSync(join(root, ".data/memory-1.txt"), "utf8");
    assert.ok(activeMem.includes("Be terse"));

    const chat = await dots("read", key, "dot-1");
    assert.ok(!JSON.stringify(chat).includes(SECRET_TOKEN));
    const { refs, ...chatPayload } = chat;
    assert.equal(sendNative(env, chatPayload).new, 1);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("claude + claude_duet: null profile fields succeed, invalid profile types fail closed", async () => {
  const resources = [
    `https://claude.ai/edge-api/bootstrap/${ORG_A}/app_start`,
    `https://claude.ai/api/organizations/${ORG_A}/chat_conversations_v2?limit=30&offset=0&archived=false`,
  ];
  let profileBody = {
    conversation_preferences: null,
    cowork_global_instructions: null,
    cowork_instructions_union: false,
  };
  const fetchMock = async input => {
    const u = new URL(input.toString(), "https://claude.ai");
    if (u.pathname === `/edge-api/bootstrap/${ORG_A}/app_start`) {
      return jsonResp({
        account: { uuid: ACC_A, email_address: "u@e.test", memberships: [{ organization: { uuid: ORG_A } }] },
      });
    }
    if (u.pathname === "/api/account_profile") return jsonResp(profileBody);
    if (u.pathname === `/api/organizations/${ORG_A}/memory`) return jsonResp({ memory: "" });
    return jsonResp({ error: "not_found" }, 404);
  };
  const claude = loadAdapter("claude.js", "claude", "https://claude.ai", resources, fetchMock);
  const duet = loadAdapter("claude_duet.js", "claude_duet", "https://claude.ai", resources, fetchMock);
  const key = `${ACC_A}/${ORG_A}`;

  const cm = await claude("memory", key);
  const dm = await duet("memory", key);
  assert.equal(cm.instructions, "");
  assert.equal(cm.memory, "");
  assert.equal(dm.instructions, "");
  assert.equal(dm.memory, "");

  profileBody = { conversation_preferences: { bad: true }, cowork_global_instructions: null };
  await assert.rejects(() => claude("memory", key));
  await assert.rejects(() => duet("memory", key));

  profileBody = { conversation_preferences: null, cowork_global_instructions: { bad: true } };
  await assert.rejects(() => duet("memory", key));
});

test("malformed schemas fail closed, duet never duplicates CLAUDE_AI, and checkpoints isolate services", async () => {
  const root = mkdtempSync(join(tmpdir(), "nb-providers-malformed-"));
  const env = { ...process.env, NOTEBOOKS_HOME: root };
  try {
    assert.equal(spawnSync(binary, ["setup"], { env }).status, 0);

    // 1. Duet must NOT include CLAUDE_AI or undefined-platform conversations.
    const resources = [`https://claude.ai/edge-api/bootstrap/${ORG_A}/app_start`];
    let hasDuet = true;
    const duetFetch = async input => {
      const u = new URL(input.toString(), "https://claude.ai");
      if (u.pathname === `/edge-api/bootstrap/${ORG_A}/app_start`) {
        return jsonResp({
          account: { uuid: ACC_A, email_address: "u@e.test", memberships: [{ organization: { uuid: ORG_A } }] },
        });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/chat_conversations_v2`) {
        return jsonResp({
          data: [{ uuid: CID_1, platform: "CLAUDE_AI" }, { uuid: CID_2 }, ...(hasDuet && u.searchParams.get("archived") === "true" ? [{ uuid: CID_PROJ, platform: "DUET" }] : [])],
          has_more: false,
        });
      }
      return jsonResp({ error: "not_found" }, 404);
    };
    const duet = loadAdapter("claude_duet.js", "claude_duet", "https://claude.ai", resources, duetFetch);
    assert.deepEqual([...(await duet("list", `${ACC_A}/${ORG_A}`))], [CID_PROJ]);

    assert.equal((await duet("account-info")).hasContent, true);
    hasDuet = false;
    assert.equal((await duet("account-info")).hasContent, false);

    // 2. Truncated Claude message or unknown block type must fail closed.
    const claudeBadFetch = async input => {
      const u = new URL(input.toString(), "https://claude.ai");
      if (u.pathname === `/edge-api/bootstrap/${ORG_A}/app_start`) {
        return jsonResp({
          account: { uuid: ACC_A, email_address: "u@e.test", memberships: [{ organization: { uuid: ORG_A } }] },
        });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/chat_conversations_v2`) {
        return jsonResp({ data: [{ uuid: CID_1 }], has_more: false });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/chat_conversations/${CID_1}`) {
        return jsonResp({
          uuid: CID_1,
          name: "Bad",
          chat_messages: [
            {
              uuid: "m1",
              sender: "human",
              created_at: "2026-12-28T10:00:00Z",
              truncated: true,
              content: [],
              files: [],
              attachments: [],
            },
          ],
        });
      }
      return jsonResp({ error: "not_found" }, 404);
    };
    const claudeBad = loadAdapter(
      "claude.js",
      "claude",
      "https://claude.ai",
      [...resources, `https://claude.ai/api/organizations/${ORG_A}/chat_conversations_v2`],
      claudeBadFetch,
    );
    await assert.rejects(() => claudeBad("read", `${ACC_A}/${ORG_A}`, CID_1));

    // 3. Malformed Codex accounts/check (object instead of array) and missing turns fail closed.
    const codexBadAcct = loadAdapter("chatgpt_codex.js", "chatgpt_codex", "https://chatgpt.com", [], async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session")
        return jsonResp({ accessToken: "tok", user: { id: "u1" }, account: { id: "a1" } });
      if (u.pathname === "/backend-api/wham/accounts/check")
        return jsonResp({ default_account_id: "a1", accounts: { a1: {} } });
      return jsonResp({}, 404);
    });
    await assert.rejects(() => codexBadAcct("identify"));

    const codexBadTask = loadAdapter("chatgpt_codex.js", "chatgpt_codex", "https://chatgpt.com", [], async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session")
        return jsonResp({ accessToken: "tok", user: { id: "u1" }, account: { id: "a1" } });
      if (u.pathname === "/backend-api/wham/accounts/check")
        return jsonResp({ default_account_id: "a1", account_ordering: ["a1"], accounts: [{ id: "a1" }] });
      if (u.pathname === "/backend-api/wham/tasks/bad_task") return jsonResp({ id: "bad_task", title: "No turns" });
      return jsonResp({ detail: "not found" }, 404);
    });
    await assert.rejects(() => codexBadTask("read", "u1/a1", "bad_task"), /schema/);

    // 4. Dots 404 exposes FEATURE_UNAVAILABLE (distinct from empty list).
    const dots404 = loadAdapter("chatgpt_dots.js", "chatgpt_dots", "https://chatgpt.com", [], async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session")
        return jsonResp({ accessToken: "tok", user: { id: "u1" }, account: { id: "a1" } });
      if (u.pathname === "/backend-api/accounts/check/v4-2023-04-27")
        return jsonResp({ account_ordering: ["a1"], accounts: { a1: {} } });
      return jsonResp({ detail: "not found" }, 404);
    });
    await assert.rejects(
      () => dots404("list", "u1/a1"),
      err => err.code === "FEATURE_UNAVAILABLE" && err.status === 404,
    );

    // 5. Real Rust checkpoint isolation: claude and claude_duet sharing the same account key never collide.
    const acct = `${ACC_A}/${ORG_A}`;
    const r1 = sendNative(env, { version: 1, service: "claude", account: acct, op: "sync-start", items: [CID_1] });
    const r2 = sendNative(env, {
      version: 1,
      service: "claude_duet",
      account: acct,
      op: "sync-start",
      items: [CID_PROJ],
    });
    assert.equal(r1.ok, true);
    assert.equal(r2.ok, true);
    assert.notEqual(r1.run, r2.run);
    assert.deepEqual(sendNative(env, { version: 1, service: "claude", account: acct, op: "sync-state" }).pending, [
      CID_1,
    ]);
    assert.deepEqual(sendNative(env, { version: 1, service: "claude_duet", account: acct, op: "sync-state" }).pending, [
      CID_PROJ,
    ]);
    // Cross-service ack with another service's run must fail.
    assert.equal(
      sendNative(env, {
        version: 1,
        service: "claude_duet",
        account: acct,
        op: "sync-ack",
        run: r1.run,
        id: CID_PROJ,
        empty: true,
      }).ok,
      false,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("fail-closed list, detail, branch, memory, and account recheck regressions", async () => {
  const resources = [
    `https://claude.ai/edge-api/bootstrap/${ORG_A}/app_start`,
    `https://claude.ai/api/organizations/${ORG_A}/chat_conversations_v2?limit=30&offset=0&archived=false`,
  ];

  // 1. Claude: malformed projects payload & invalid project entry fail closed
  const makeClaude = (overrides = {}) =>
    loadAdapter("claude.js", "claude", "https://claude.ai", resources, async input => {
      const u = new URL(input.toString(), "https://claude.ai");
      if (u.pathname === `/edge-api/bootstrap/${ORG_A}/app_start`) {
        return jsonResp({
          account: { uuid: ACC_A, email_address: "u@e.test", memberships: [{ organization: { uuid: ORG_A } }] },
        });
      }
      if (overrides[u.pathname]) return overrides[u.pathname](u);
      if (u.pathname === `/api/organizations/${ORG_A}/chat_conversations_v2`) {
        return jsonResp({ data: [], has_more: false });
      }
      if (u.pathname === `/api/organizations/${ORG_A}/projects`) return jsonResp([]);
      return jsonResp({ error: "not_found" }, 404);
    });

  await assert.rejects(
    () =>
      makeClaude({ [`/api/organizations/${ORG_A}/projects`]: () => jsonResp({ bad: true }) })(
        "list",
        `${ACC_A}/${ORG_A}`,
      ),
    /projects/,
  );
  await assert.rejects(
    () =>
      makeClaude({ [`/api/organizations/${ORG_A}/projects`]: () => jsonResp([{ uuid: "not-a-uuid" }]) })(
        "list",
        `${ACC_A}/${ORG_A}`,
      ),
    /project entry/,
  );
  await assert.rejects(() =>
    makeClaude({ [`/api/organizations/${ORG_A}/chat_conversations_v2`]: () => jsonResp([{ uuid: "bad" }]) })(
      "list",
      `${ACC_A}/${ORG_A}`,
    ),
  );
  let cPage = 0;
  await assert.rejects(
    () =>
      makeClaude({
        [`/api/organizations/${ORG_A}/chat_conversations_v2`]: () =>
          jsonResp({ data: [{ uuid: cPage++ === 0 ? CID_1 : CID_2 }], has_more: true, next_cursor: "loop" }),
      })("list", `${ACC_A}/${ORG_A}`),
    /cursor loop/,
  );
  await assert.rejects(() =>
    makeClaude({
      [`/api/organizations/${ORG_A}/chat_conversations/${CID_1}`]: () =>
        jsonResp({
          uuid: CID_1,
          name: "Bad",
          chat_messages: [
            {
              uuid: "m1",
              parent_message_uuid: 123,
              sender: "human",
              created_at: "2026-12-28T10:00:00Z",
              truncated: false,
              content: [{ type: "text", text: "ok" }],
              files: [],
              attachments: [],
            },
          ],
        }),
    })("read", `${ACC_A}/${ORG_A}`, CID_1),
  );
  await assert.rejects(
    () =>
      makeClaude({
        [`/api/organizations/${ORG_A}/chat_conversations/${CID_1}`]: () =>
          jsonResp({
            uuid: CID_1,
            name: "BadText",
            chat_messages: [
              {
                uuid: "m1",
                parent_message_uuid: null,
                sender: "human",
                created_at: "2026-12-28T10:00:00Z",
                truncated: false,
                content: [],
                text: { bad: true },
                files: [],
                attachments: [],
              },
            ],
          }),
      })("read", `${ACC_A}/${ORG_A}`, CID_1),
    /message text/,
  );

  // 2. Duet: 404 exposes FEATURE_UNAVAILABLE and cursor loop fails closed
  const makeDuet = handler =>
    loadAdapter("claude_duet.js", "claude_duet", "https://claude.ai", resources, async input => {
      const u = new URL(input.toString(), "https://claude.ai");
      if (u.pathname === `/edge-api/bootstrap/${ORG_A}/app_start`) {
        return jsonResp({
          account: { uuid: ACC_A, email_address: "u@e.test", memberships: [{ organization: { uuid: ORG_A } }] },
        });
      }
      return handler(u);
    });
  await assert.rejects(
    () => makeDuet(() => jsonResp({ error: "not_found" }, 404))("list", `${ACC_A}/${ORG_A}`),
    err => err.code === "FEATURE_UNAVAILABLE" && err.status === 404,
  );
  let dPage = 0;
  await assert.rejects(
    () =>
      makeDuet(() =>
        jsonResp({
          data: [{ uuid: dPage++ === 0 ? CID_1 : CID_2, platform: "DUET" }],
          has_more: true,
          next_cursor: "same",
        }),
      )("list", `${ACC_A}/${ORG_A}`),
    /cursor loop/,
  );

  // 3. Dots: invalid list item, invalid memory entry, unknown role, bad content, id mismatch, failed recheck
  const makeDots = (handler, sessionFn) => {
    let calls = 0;
    return loadAdapter("chatgpt_dots.js", "chatgpt_dots", "https://chatgpt.com", [], async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session") {
        calls++;
        if (sessionFn && calls > 1) return sessionFn();
        return jsonResp({ accessToken: "tok", user: { id: "u1" }, account: { id: "a1" } });
      }
      if (u.pathname === "/backend-api/accounts/check/v4-2023-04-27") {
        return jsonResp({ account_ordering: ["a1"], accounts: { a1: {} } });
      }
      return handler(u);
    });
  };
  await assert.rejects(
    () => makeDots(() => jsonResp({ items: [{ name: "missing-id" }], cursor: null }))("list", "u1/a1"),
    /Invalid Dot list item/,
  );
  await assert.rejects(
    () =>
      makeDots(() => jsonResp({ items: [{ id: "d1", instructions: { bad: true } }], cursor: null }))("memory", "u1/a1"),
    /Invalid Dot instructions/,
  );
  await assert.rejects(
    () => makeDots(() => jsonResp({ id: "other", messages: [] }))("read", "u1/a1", "dot-1"),
    /id mismatch/,
  );
  await assert.rejects(
    () =>
      makeDots(() =>
        jsonResp({
          id: "dot-1",
          messages: [{ id: "m1", role: "mystery", text: "hi", created_at: "2026-12-28T10:00:00Z" }],
        }),
      )("read", "u1/a1", "dot-1"),
    /Unknown Dot message role/,
  );
  await assert.rejects(
    () =>
      makeDots(() =>
        jsonResp({
          id: "dot-1",
          messages: [{ id: "m1", role: "user", content: [{ text: "nested" }], created_at: "2026-12-28T10:00:00Z" }],
        }),
      )("read", "u1/a1", "dot-1"),
    /Invalid Dot message content/,
  );
  await assert.rejects(
    () =>
      makeDots(
        () => jsonResp({ items: [], cursor: null }),
        () => jsonResp({}, 500),
      )("list", "u1/a1"),
    err => err.status === 500,
  );

  // 4. Codex: dual 404 memory -> FEATURE_UNAVAILABLE, non-array envs, invalid instruction, bad list/legacy, bad turn, failed recheck
  const makeCodex = (handler, sessionFn) => {
    let calls = 0;
    return loadAdapter("chatgpt_codex.js", "chatgpt_codex", "https://chatgpt.com", [], async input => {
      const u = new URL(input.toString(), "https://chatgpt.com");
      if (u.pathname === "/api/auth/session") {
        calls++;
        if (sessionFn && calls > 1) return sessionFn();
        return jsonResp({ accessToken: "tok", user: { id: "u1" }, account: { id: "a1" } });
      }
      if (u.pathname === "/backend-api/wham/accounts/check") {
        return jsonResp({ default_account_id: "a1", account_ordering: ["a1"], accounts: [{ id: "a1" }] });
      }
      return handler(u);
    });
  };
  await assert.rejects(
    () => makeCodex(() => jsonResp({ detail: "not found" }, 404))("memory", "u1/a1"),
    err => err.code === "FEATURE_UNAVAILABLE" && err.status === 404,
  );
  await assert.rejects(
    () =>
      makeCodex(u => (u.pathname.includes("wham/environments") ? jsonResp({ bad: true }) : jsonResp([], 404)))(
        "memory",
        "u1/a1",
      ),
    /environments schema/,
  );
  await assert.rejects(
    () =>
      makeCodex(u =>
        u.pathname.includes("wham/environments") ? jsonResp([{ id: "e1", instructions: 42 }]) : jsonResp([], 404),
      )("memory", "u1/a1"),
    /instruction field/,
  );
  await assert.rejects(
    () =>
      makeCodex(u =>
        u.pathname === "/backend-api/wham/tasks/list" ? jsonResp({ items: [{}], cursor: null }) : jsonResp({}, 404),
      )("list", "u1/a1"),
    /Invalid Codex task list item/,
  );
  await assert.rejects(
    () =>
      makeCodex(u => {
        if (u.pathname === "/backend-api/wham/tasks/list") return jsonResp({ items: [], cursor: null });
        if (u.pathname === "/backend-api/codex/tasks") return jsonResp({ bad: true });
        return jsonResp({}, 404);
      })("list", "u1/a1"),
    /legacy Codex task list/,
  );
  await assert.rejects(
    () => makeCodex(() => jsonResp({ id: "wrong", turns: [] }))("read", "u1/a1", "task_1"),
    /id mismatch/,
  );
  await assert.rejects(
    () =>
      makeCodex(() =>
        jsonResp({ id: "task_1", created_at: 1700000000, turns: [{ id: "t1", role: "weird", text: "hi" }] }),
      )("read", "u1/a1", "task_1"),
    /Unknown Codex turn role/,
  );
  await assert.rejects(
    () =>
      makeCodex(() =>
        jsonResp({
          id: "task_1",
          created_at: 1700000000,
          turns: [{ id: "t1", role: "user", content: [{ text: "nested" }] }],
        }),
      )("read", "u1/a1", "task_1"),
    /Invalid Codex turn content/,
  );
  await assert.rejects(
    () =>
      makeCodex(
        u =>
          u.pathname === "/backend-api/wham/tasks/list" ? jsonResp({ items: [], cursor: null }) : jsonResp({}, 404),
        () => jsonResp({}, 401),
      )("list", "u1/a1"),
    err => err.status === 401,
  );
});
