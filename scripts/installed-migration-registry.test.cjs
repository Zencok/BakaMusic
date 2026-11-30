const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { once } = require("node:events");
const { PluginManager, app, config, configuration, handlers, taskRoot, provider, providerId, resolver, resolverId } = require("./v2-registry.test.cjs");

async function main() {
    const managers = [];
    const windowManager = { mainWindow: { isDestroyed: () => false, webContents: { send() {} } } };
    const create = async () => { const manager = new PluginManager(); managers.push(manager); await manager.setup(windowManager); return manager; };
    const write = (name, code) => { const file = path.join(taskRoot, name); fs.writeFileSync(file, code); return file; };
    const targetId = "cc.baka.migration-target";
    const otherId = "test.migration.other";
    const foreignId = "test.migration.foreign";
    const begin = (id, target) => handlers.get("@shared/plugin-manager/begin-installed-migration")({ role: "main" }, id, target);
    const complete = (id, target) => handlers.get("@shared/plugin-manager/complete-installed-migration")({ role: "main" }, id, target);
    try {
        let manager = await create();
        const sourceFile = write("source.js", provider());
        const targetFile = write("target.js", provider("1.0.0", targetId));
        await manager.installPluginFromLocalFile(sourceFile);
        await manager.installPluginFromLocalFile(targetFile);
        await manager.installPluginFromLocalFile(write("other.js", provider("1.0.0", otherId)));
        await manager.installPluginFromLocalFile(write("foreign.js", provider("1.0.0", foreignId).replace('sourceId:"fixture"', 'sourceId:"foreign"')));
        await manager.installPluginFromLocalFile(write("resolver.js", resolver));
        const binding = handlers.get("@shared/plugin-manager/set-resolver-binding");
        await assert.rejects(binding({ role: "main" }, otherId, resolverId), /Only public cc.baka/,
            "same-source third-party providers cannot opt into public resolver binding");
        await binding({ role: "main" }, otherId, null);
        await assert.rejects(binding({ role: "mv" }, providerId, resolverId));
        config.setConfig({ "private.pluginMeta": { [resolverId]: { disabled: true } } });
        await assert.rejects(binding({ role: "main" }, providerId, resolverId), /resolver is unavailable/);
        config.setConfig({ "private.pluginMeta": { [resolverId]: { disabled: false } } });
        for (const id of [providerId, targetId]) {
            await binding({ role: "main" }, id, resolverId);
            assert.equal(manager.registryState.resolverBindings.find((entry) => entry.providerId === id).resolverId, resolverId);
            const result = await manager.invoke({ providerId: id, capability: "media.resolve", request: { entity: { id: 42 }, quality: "128k" } });
            assert.equal(result.url, "https://resolver.example/42/prepared", "applying the enabled resolver changes actual native playback routing");
        }
        await assert.rejects(begin(providerId, providerId), /same source identity/);
        await assert.rejects(begin(providerId, foreignId), /same source identity/);
        await assert.rejects(begin(providerId, resolverId), /same source identity/);
        await assert.rejects(handlers.get("@shared/plugin-manager/begin-installed-migration")({ role: "mv" }, providerId, targetId));
        config.setConfig({ "private.pluginMeta": { [targetId]: { disabled: true } } });
        await assert.rejects(begin(providerId, targetId), /same source identity/);
        const originalMeta = { [providerId]: { disabled: true, userVariables: { token: "source" } }, [targetId]: { userVariables: { token: "target" } } };
        config.setConfig({ "private.pluginMeta": originalMeta });
        const beforeFiles = new Map(manager.plugins.map((plugin) => [plugin.path, fs.readFileSync(plugin.path, "utf8")]));
        const ticket = await begin(providerId, targetId);
        assert.deepEqual(structuredClone(ticket), { id: providerId, targetId, aliases: { [providerId]: targetId } });
        const journal = path.join(taskRoot, "installed-plugin-migrations.json");
        assert.equal(JSON.parse(fs.readFileSync(journal, "utf8")).records[0].targetId, targetId, "pin is durable before begin responds");
        assert.deepEqual(manager.registryState.installedMigrations, [{ id: providerId, targetId }], "UI can restore the pinned target for retry");
        assert.deepEqual(await begin(providerId, targetId), ticket);
        await assert.rejects(begin(providerId, otherId), /pinned/);
        await assert.rejects(manager.uninstallPlugin(providerId), /plugin_migration_busy/);
        await assert.rejects(manager.uninstallPlugin(targetId), /plugin_migration_busy/);
        await assert.rejects(manager.uninstallAllPlugins(), /plugin_migration_busy/);
        await assert.rejects(manager.installPluginFromLocalFile(targetFile), /plugin_migration_busy/);
        const editedMeta = { ...originalMeta, [targetId]: { userVariables: { token: "changed" } } };
        config.setConfig({ "private.pluginMeta": editedMeta });
        assert.deepEqual(await begin(providerId, targetId), ticket, "editing settings never strands a data migration retry");
        const legacyDirectory = path.join(taskRoot, "bakamusic-plugins");
        fs.mkdirSync(legacyDirectory, { recursive: true });
        const legacyFile = write("legacy-temp.js", "module.exports={platform:'legacy-fixture',name:'Legacy Fixture'};");
        fs.renameSync(legacyFile, path.join(legacyDirectory, "legacy-fixture.js"));
        await manager.loadAllPlugins();
        const retired = manager.registryState.retiredPlugins.find((entry) => entry.platform === "legacy-fixture");
        assert.ok(retired);
        await assert.rejects(manager.beginRetiredMigration(retired.id, targetId), /plugin_migration_busy/);
        await assert.rejects(manager.beginRetiredMigration(retired.id, providerId), /plugin_migration_busy/);
        const previousJournal = JSON.parse(fs.readFileSync(journal, "utf8"));
        previousJournal.records[0].sourceSettingsHash = "0".repeat(64);
        previousJournal.records[0].targetSettingsHash = "1".repeat(64);
        fs.writeFileSync(journal, JSON.stringify(previousJournal));
        manager.host.dispose(); config.offConfigUpdated(manager.onConfigUpdated);
        manager = await create();
        assert.deepEqual(await begin(providerId, targetId), ticket, "restart retains the original migration target");
        await assert.rejects(begin(providerId, otherId), /pinned/);
        await complete(providerId, targetId);
        assert.deepEqual(JSON.parse(fs.readFileSync(journal, "utf8")).records, []);
        assert.equal(manager.registryState.installedMigrations, undefined);
        assert.deepEqual(configuration["private.pluginMeta"], editedMeta, "completing migration preserves settings edited during retry");
        for (const [file, body] of beforeFiles) assert.equal(fs.readFileSync(file, "utf8"), body, "both installed packages remain untouched");
        assert.ok(manager.plugins.some((plugin) => plugin.id === providerId));
        assert.ok(manager.plugins.some((plugin) => plugin.id === targetId));
        await manager.beginRetiredMigration(retired.id, targetId);
        await assert.rejects(begin(providerId, targetId), /plugin_migration_busy/, "legacy target cannot participate in an installed migration");
        await assert.rejects(begin(targetId, otherId), /plugin_migration_busy/, "legacy target cannot become an installed migration donor");
        await manager.removeRetiredPlugin(retired.id);
        await manager.uninstallPlugin(targetId);
        console.log("installed-migration-registry: native resolver application, sender/compatibility checks, disabled source, durable pins/retry, settings and package preservation passed");
    } finally {
        const stopped = managers.map((manager) => {
            const child = manager.host.child; return child && child.exitCode === null ? once(child, "exit") : Promise.resolve();
        });
        app.emit("before-quit"); await Promise.allSettled(stopped);
        fs.rmSync(taskRoot, { recursive: true, force: true });
    }
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
