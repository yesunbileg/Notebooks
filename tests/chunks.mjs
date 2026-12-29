import { readFileSync, mkdtempSync, rmSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { runInNewContext } from "node:vm";
import assert from "node:assert/strict";
import test from "node:test";

for (const ranged of [false, true])
  test(
    (ranged ? "ranged" : "chunked") + " web transfer is invisible to build until complete; hash and replay verified",
    async () => {
      const root = mkdtempSync(join(tmpdir(), "nb-chunked-")),
        env = { ...process.env, NOTEBOOKS_HOME: root };
      const binary = new URL("../target/release/notebooks", import.meta.url).pathname;
      const run = op => spawnSync(binary, [op], { env, encoding: "utf8" });
      const send = v => {
        const b = Buffer.from(JSON.stringify(v)),
          n = Buffer.alloc(4);
        n.writeUInt32LE(b.length);
        const r = spawnSync(binary, ["native"], { env, input: Buffer.concat([n, b]) });
        assert.equal(r.status, 0);
        return JSON.parse(r.stdout.subarray(4));
      };
      const service = "chatgpt",
        account = "a",
        id = "c",
        mid = "m",
        CHUNK = 4 * 1024 * 1024;
      const data = Buffer.alloc(CHUNK + 7, 42),
        sha = createHash("sha256").update(data).digest("hex");
      const meta = {
        version: 1,
        op: "file",
        service,
        account,
        id,
        mid,
        ...(ranged ? { source_id: "source-file-1" } : { sha }),
        size: data.length,
        at: 1000,
        name: "fixture.bin",
      };
      const wrap = v => send({ version: 1, service, account, ...v });
      const chunk = offset => {
        const piece = data.subarray(offset, offset + CHUNK);
        return {
          ...meta,
          op: ranged ? "file-range" : "file-chunk",
          offset,
          ...(ranged ? { chunkSha: createHash("sha256").update(piece).digest("hex") } : {}),
          data: piece.toString("base64"),
        };
      };
      const syncBatch = runInNewContext(
        "(" + readFileSync(new URL("../extension/sync.js", import.meta.url), "utf8") + ")",
      );
      let fail = true,
        corrupt = false,
        resumable = false,
        offsets = [];
      const invoke = async (op, key, item) => {
        assert.equal(key, account);
        if (op === "memory")
          return {
            op: "memory",
            account: key,
            service: service,
            entries: { saved_memory: "fixture", custom_instructions: "fixture" },
          };
        if (op === "list") return [id];
        if (op === "read")
          return {
            version: 1,
            service,
            account,
            id,
            title: "Test",
            sourceCount: 1,
            files: 1,
            refs: [{ id }],
            messages: [{ id: mid, at: 1000, role: "user", text: "fixture" }],
          };
        if (op === "file") return { ...meta, chunked: true, ranged, resumable, transfer: "synthetic" };
        if (op === "file-chunk") {
          assert.equal(item.transfer, "synthetic");
          offsets.push(item.offset);
          if (fail && item.offset > 0) throw Error("interrupted");
          const c = chunk(item.offset);
          if (corrupt && item.offset > 0) c.data = Buffer.alloc(7, 43).toString("base64");
          return c;
        }
        throw Error("unknown operation");
      };
      try {
        assert.equal(run("setup").status, 0);
        const args = { service, account, invoke, send, limit: 1 };
        await assert.rejects(syncBatch(args));
        assert.equal(wrap({ op: "sync-state" }).done, 0);
        assert.equal(run("build").stdout.trim(), "Built: 0");
        assert.equal(readdirSync(join(root, "Files")).length, 0);
        assert.equal(send({ ...chunk(CHUNK), account: "wrong" }).ok, false);
        fail = false;
        corrupt = true;
        resumable = ranged;
        offsets = [];
        await assert.rejects(syncBatch(args));
        assert.equal(wrap({ op: "sync-state" }).done, 0);
        assert.equal(readdirSync(join(root, "Files")).length, 0);
        if (ranged) assert.deepEqual(offsets, [CHUNK]);
        corrupt = false;
        const ok = await syncBatch(args);
        assert.equal(ok.prepared, true);
        assert.equal(ok.filesVerified, 1);
        assert.equal(ok.linked, 1);
        assert.equal(readdirSync(join(root, ".data/incoming")).length, 0);
        const output = join(root, "Files/1970-01/01-08-00_fixture_" + sha.slice(0, 12) + ".bin");
        assert.equal(createHash("sha256").update(readFileSync(output)).digest("hex"), sha);
        const replay = await syncBatch({ ...args, restart: true });
        assert.equal(replay.linked, 0);
        assert.equal(replay.skipped, 1);
        assert.equal(readdirSync(join(root, "Files/1970-01")).length, 1);
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    },
  );
