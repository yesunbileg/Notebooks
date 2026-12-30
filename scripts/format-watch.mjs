// Weekly check: did an upstream CLI add or remove a record, part or message type?
// Only type names are compared, so ordinary code changes stay quiet.
// Usage: node scripts/format-watch.mjs [--update]
// Agy (Antigravity CLI) is closed source and cannot be watched.
import fs from "node:fs";

const RAW = "https://raw.githubusercontent.com/";
const baselineUrl = new URL("format-baseline.json", import.meta.url);

const snake = name => name.replace(/(?<=[a-z0-9])[A-Z]/g, "_$&").toLowerCase();

/** Variant names of a Rust enum, as serde's snake_case tags. */
function variants(source, name) {
  const start = source.search(new RegExp(`enum ${name}\\b[^{]*\\{`));
  if (start < 0) throw Error("enum " + name + " not found");
  const out = [];
  let depth = 0;
  for (const line of source.slice(start).split("\n")) {
    const variant = depth === 1 && line.match(/^\s*([A-Z]\w*)\s*(\{|\(|,|$)/);
    if (variant) out.push(snake(variant[1]));
    depth += (line.match(/\{/g) || []).length - (line.match(/\}/g) || []).length;
    if (depth === 0 && line.includes("}")) break;
  }
  return out;
}

const tags = source => [...source.matchAll(/(?:Schema\.tag|Schema\.Literal|type: "?)\(?"([a-z][a-z-]*)"/g)].map(m => m[1]);

const TARGETS = {
  "codex rollout records": ["openai/codex/main/codex-rs/history/src/rollout_payload.rs", s => variants(s, "RolloutItemWire")],
  "codex content items": ["openai/codex/main/codex-rs/protocol/src/models.rs", s => variants(s, "ContentItem")],
  "opencode 2.x messages": ["anomalyco/opencode/dev/packages/schema/src/session-message.ts", tags],
  "opencode 1.x parts": ["anomalyco/opencode/dev/packages/schema/src/v1/session.ts", tags],
  "opencode tables": [
    "anomalyco/opencode/dev/packages/core/src/session/sql.ts",
    s => [...s.matchAll(/sqliteTable\(\s*"(\w+)"/g)].map(m => m[1]),
  ],
};

const current = {};
for (const [label, [path, extract]] of Object.entries(TARGETS)) {
  const response = await fetch(RAW + path, { signal: AbortSignal.timeout(30000) });
  if (!response.ok) throw Error(label + ": HTTP " + response.status + " for " + path);
  current[label] = [...new Set(extract(await response.text()))].sort();
  if (!current[label].length) throw Error(label + ": nothing extracted, the source layout changed");
}

if (process.argv.includes("--update")) {
  fs.writeFileSync(baselineUrl, JSON.stringify(current, null, 2) + "\n");
  console.log("Baseline updated.");
} else {
  const baseline = JSON.parse(fs.readFileSync(baselineUrl, "utf8"));
  let changed = false;
  for (const label of Object.keys(TARGETS)) {
    const added = current[label].filter(x => !baseline[label]?.includes(x));
    const removed = (baseline[label] || []).filter(x => !current[label].includes(x));
    if (!added.length && !removed.length) continue;
    changed = true;
    console.log(label + ": added [" + added.join(", ") + "] removed [" + removed.join(", ") + "]");
  }
  console.log(changed ? "Formats changed: review the adapters, then run with --update." : "No format changes.");
  process.exitCode = changed ? 1 : 0;
}
