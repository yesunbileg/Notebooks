import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

test("shell runner selects durable account and rejects mismatched or ambiguous runs", () => {
  const root = mkdtempSync(join(tmpdir(), "nb-runner-"));
  try {
    mkdirSync(join(root, ".data"));
    const db = join(root, ".data", "archive.sqlite");
    const seed = spawnSync(
      "python3",
      [
        "-c",
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.close()",
        db,
        "CREATE TABLE web_sync_run(id INTEGER,service TEXT,account TEXT);" +
          "CREATE TABLE web_sync_item(run INTEGER,cid TEXT,done INTEGER);" +
          "INSERT INTO web_sync_run VALUES(1,'chatgpt','synthetic-a');" +
          "INSERT INTO web_sync_item VALUES(1,'sample',1);",
      ],
      { encoding: "utf8" },
    );
    assert.equal(seed.status, 0, seed.stderr);
    const repo = fileURLToPath(new URL("../", import.meta.url));
    const env = {
      ...process.env,
      DB: db,
      REPO: repo,
      STAGE: join(root, "stage"),
      LOCK: join(root, "lock"),
      BLOCKED: join(root, "blocked.json"),
      BLOCKED_PERSIST: join(root, "persisted.json"),
      PLAYWRITER_BIN: "/bin/false",
      ACCT: "",
      RUN_ID: "",
    };
    const run = extra =>
      spawnSync("bash", [join(repo, "run-chatgpt.sh"), "123", "1"], {
        cwd: repo,
        env: { ...env, ...extra },
        encoding: "utf8",
      });
    const good = run({});
    assert.equal(good.status, 0, good.stderr);
    assert.match(good.stdout, /pending=0/);
    assert.equal(run({ ACCT: "wrong" }).status, 1);
    assert.equal(run({ RUN_ID: "999" }).status, 1);
    const add = spawnSync(
      "python3",
      [
        "-c",
        "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.close()",
        db,
        "INSERT INTO web_sync_run VALUES(2,'chatgpt','synthetic-b');" +
          "INSERT INTO web_sync_item VALUES(2,'sample2',1);",
      ],
      { encoding: "utf8" },
    );
    assert.equal(add.status, 0, add.stderr);
    assert.equal(run({}).status, 1);
    assert.equal(run({ RUN_ID: "2" }).status, 0);
    assert.equal(run({ ACCT: "synthetic-b" }).status, 0);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
