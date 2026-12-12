const assert = require("node:assert/strict");
require("fake-indexeddb/auto");
require("./register-test-aliases.cjs");
const { pluginMigrationDB } = require("../src/renderer/core/plugin-migration/backup.ts");
const { replayCompletedPluginMigrations } = require("../src/renderer/core/plugin-migration/replay.ts");

async function main() {
    const ticket = { id: "fixture", targetId: "test.provider", aliases: { old: "test.provider" } };
    let calls = 0;
    const migrate = async (aliases) => { assert.deepEqual(aliases, ticket.aliases); calls++; };
    await replayCompletedPluginMigrations([ticket], migrate);
    await replayCompletedPluginMigrations([ticket], migrate);
    assert.equal(calls, 1, "completed operations are skipped within the same origin");
    // A second Chromium origin has a separate database with no completion rows.
    await pluginMigrationDB.completed.clear();
    await replayCompletedPluginMigrations([ticket], migrate);
    assert.equal(calls, 2, "the shared package journal cannot skip a new origin");
    await pluginMigrationDB.completed.clear();
    await assert.rejects(replayCompletedPluginMigrations([ticket], async () => {
        throw new Error("write failed");
    }), /write failed/);
    assert.equal(await pluginMigrationDB.completed.count(), 0);
    await replayCompletedPluginMigrations([ticket], migrate);
    assert.equal(calls, 3, "failed writes remain retryable");
    await assert.rejects(replayCompletedPluginMigrations([
        { ...ticket, aliases: { old: "other.provider" } },
    ], migrate), /invalid_aliases/);
    assert.equal(calls, 3);
    await pluginMigrationDB.delete();
    console.log("Plugin migration origin replay tests passed");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
