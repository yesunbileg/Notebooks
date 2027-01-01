// Reproducible `sync` benchmark on generated Codex and Agy sessions.
// Usage: node scripts/bench.mjs <notebooks-binary> [codex-sessions] [agy-sessions]
import { spawnSync } from "node:child_process";
import { appendFileSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const [binary, codexCount = "2000", agyCount = "500"] = process.argv.slice(2);
if (!binary) throw Error("usage: node scripts/bench.mjs <notebooks-binary> [codex] [agy]");
const bin = resolve(binary);
const root = resolve("target/bench-data");
rmSync(root, { recursive: true, force: true });

const AT = "2026-12-27T08:59:00.000Z";
const BODY = "Archive benchmark text with enough words to look like a real answer. ".repeat(20);
const line = value => JSON.stringify(value) + "\n";
const codexMessage = (role, text) =>
  line({
    timestamp: AT,
    type: "response_item",
    payload: { type: "message", role, content: [{ type: role === "user" ? "input_text" : "output_text", text }] },
  });

const codex = join(root, "codex/sessions/2026");
mkdirSync(codex, { recursive: true });
for (let s = 0; s < Number(codexCount); s++) {
  let file = line({ timestamp: AT, type: "session_meta", payload: { id: `bench-${s}` } });
  for (let m = 0; m < 20; m++) file += codexMessage(m % 2 ? "assistant" : "user", `${s}/${m} ${BODY}`);
  writeFileSync(join(codex, `bench-${s}.jsonl`), file);
}
for (let s = 0; s < Number(agyCount); s++) {
  const logs = join(root, `agy/brain/a${s}/.system_generated/logs`);
  mkdirSync(logs, { recursive: true });
  let file = "";
  for (let m = 0; m < 20; m++)
    file += line({
      step_index: m,
      type: m % 2 ? "PLANNER_RESPONSE" : "USER_INPUT",
      created_at: AT,
      content: m % 2 ? `${s}/${m} ${BODY}` : `<USER_REQUEST>${s}/${m} ${BODY}</USER_REQUEST>`,
    });
  writeFileSync(join(logs, "transcript_full.jsonl"), file);
}

const env = {
  ...process.env,
  HOME: root,
  NOTEBOOKS_HOME: join(root, "Memory"),
  CODEX_HOME: join(root, "codex"),
  AGY_HOME: join(root, "agy"),
  AGY_BACKUP_ROOTS: "",
  XDG_DATA_HOME: join(root, "data"),
  XDG_STATE_HOME: join(root, "state"),
};
function run(label, command) {
  const start = process.hrtime.bigint();
  const out = spawnSync(bin, [command], { env, encoding: "utf8" });
  const seconds = Number(process.hrtime.bigint() - start) / 1e9;
  if (out.status !== 0) throw Error(`${command} failed: ${out.stdout}${out.stderr}`);
  const summary = out.stdout.trim().split("\n").at(-1);
  console.log(`${label.padEnd(22)} ${seconds.toFixed(3).padStart(8)} s   ${summary}`);
}

run("setup", "setup");
run("sync (first)", "sync");
run("sync (unchanged)", "sync");
run("sync (unchanged)", "sync");
for (let s = 0; s < Number(codexCount); s += 100)
  appendFileSync(join(codex, `bench-${s}.jsonl`), codexMessage("user", "one more"));
run("sync (1% appended)", "sync");
run("build", "build");
rmSync(root, { recursive: true, force: true });
