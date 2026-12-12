const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { once } = require("node:events");
const { createHash } = require("node:crypto");
const { PluginManager, app, config, configuration, handlers, taskRoot, provider, providerId, resolver, resolverId,
    retiredMetadata, retiredStore } = require("./v2-registry.test.cjs");
const hash = (text) => createHash("sha256").update(text, "utf8").digest("hex");
const parse = retiredMetadata.readRetiredMetadata;

async function main() {
    const managers = [];
    const legacyRoot = path.join(taskRoot, "bakamusic-plugins");
    const otherRoot = path.join(taskRoot, "musicfree-plugins");
    const external = fs.mkdtempSync(path.join(os.tmpdir(), "baka-retired-outside-"));
    const windowManager = { mainWindow: { isDestroyed: () => false, webContents: { send() {} } } };
    const createManager = async () => {
        const manager = new PluginManager(); managers.push(manager); await manager.setup(windowManager); return manager;
    };
    const writeLegacy = (code, name = `${hash(code)}.js`, directory = legacyRoot) => {
        const file = path.join(directory, name); fs.writeFileSync(file, code);
        fs.writeFileSync(`${file}.integrity.json`, JSON.stringify({ sha256: hash(code) }));
        return { path: file, id: hash(file), sourceHash: hash(code), code };
    };
    const entry = (manager, id) => manager.registryState.retiredPlugins.find((value) => value.id === id);
    try {
        const literal = String.raw`module.exports = { "platform": "\u7f51\u6613\u4e91\u97f3\u4e50", name: 'Readable \'name\'', author: "Tos\x6bysun", version: '1.2.3' };`;
        assert.deepEqual(parse(literal), { platform: "网易云音乐", declaredPlatform: "网易云音乐", name: "Readable 'name'", author: "Toskysun", version: "1.2.3" });
        const compiled = `var factory = function(module, exports) { module.exports = /[{}]/.test('') ? {} : {}; };\nmodule.exports={platform:'Minified provider',version:'2',author:'Author', search:()=>\`https://example.com/\${1}\`};`;
        assert.equal(parse(compiled).name, "Minified provider");
        assert.equal(parse(compiled).platform, "Minified provider");
        const computed = `const SUFFIX=' (community)'; const VERSION='2.'+'3'; const LABEL='Provider';
            module.exports={platform:LABEL+(SUFFIX?SUFFIX:''),version:VERSION,author:'Author'};`;
        assert.deepEqual(parse(computed), { platform: "Provider (community)", declaredPlatform: "Provider (community)", name: "Provider (community)", version: "2.3", author: "Author" });
        assert.equal(parse(`const LABEL='Provider'; module.exports={platform:LABEL}; (()=>{const plugin=module.exports;plugin.search=()=>[];})();`).name, "Provider");
        assert.equal(parse(`const LABEL='Provider'; module.exports={platform:LABEL}; (()=>{const plugin=module.exports;plugin.platform='Other';})();`).platform, undefined);
        assert.equal(parse(`const LABEL='Provider'; module.exports={platform:LABEL}; (()=>{const plugin=module.exports;plugin.platform='Other';})();`).declaredPlatform, "Provider");
        assert.equal(parse(`const module={};module.exports={platform:'Shadowed'};`).declaredPlatform, undefined);
        assert.equal(parse(`module.exports={platform:'A',...unknown};`).declaredPlatform, undefined);
        assert.equal(parse(`module.exports={platform:'literal'+'expression'};`).platform, "literalexpression");
        for (const expression of [
            `getName()`, `String('Unsafe')`, `({toString(){throw Error('executed')}})+'unsafe'`,
            `globalThis.__retiredMetadataExecuted=true`, `(()=>{throw Error('executed')})()`,
            `unknown ? 'A' : 'B'`, `'A'.constructor('return process')()`,
        ]) assert.equal(parse(`module.exports={platform:${expression}};`).name, undefined);
        assert.equal(globalThis.__retiredMetadataExecuted, undefined, "static metadata never executes source expressions");
        for (const source of [
            `let LABEL='A';module.exports={platform:LABEL};`,
            `var LABEL='A';module.exports={platform:LABEL};`,
            `const LABEL=OTHER;const OTHER='A';module.exports={platform:LABEL};`,
            `const LABEL=LABEL;module.exports={platform:LABEL};`,
            `const {LABEL}={LABEL:'A'};module.exports={platform:LABEL};`,
            `{const LABEL='A';}module.exports={platform:LABEL};`,
            `const LABEL='A';const module={};module.exports={platform:LABEL};`,
            `const LABEL='A';module.exports={platform:LABEL};exports.platform='B';`,
        ]) assert.equal(parse(source).platform, undefined, source);
        const longChain = Array.from({ length: 40 }, (_, index) => `const V${index}=${index ? `V${index - 1}` : "'A'"};`).join("");
        assert.equal(parse(`${longChain}module.exports={platform:V39};`).name, undefined, "static resolution has a depth bound");
        for (const source of [
            `// module.exports={platform:'comment'}\nconst unrelated={platform:'nested'};`,
            `const text="module.exports={platform:'string'}";module.exports={nested:{platform:'nested'}};`,
            `module.exports={get platform(){throw new Error('getter ran')}};`,
            "module.exports={platform:`dynamic${1}`};",
            `module.exports={platform:'A',platform:'B'};`,
            `module.exports={platform:'A',get platform(){return 'B'}};`,
            String.raw`module.exports={platform:'A',pl\u0061tform:'B'};`,
            `module.exports={platform:'A',...unknown};`,
            `module.exports={platform:'A',[unknown]:'B'};`,
            `module.exports={platform:'A',async ['platform'](){}};`,
            `module.exports={platform:'A'}; module.exports.platform='B';`,
            `module.exports={platform:'A'}; Object.assign(module.exports,{platform:'B'});`,
            `module.exports={platform:'A'}; module.exports={platform:'B'};`,
            `const module={};module.exports={platform:'shadowed'};`,
            `function module(){} module.exports={platform:'shadowed'};`,
            `module={};module.exports={platform:'shadowed'};`,
            `if(true)module.exports={platform:'conditional'};`,
        ]) assert.equal(parse(source).platform, undefined, source);
        assert.equal(parse(`module.exports={platform:'Readable declaration',...unknown};`).name, "Readable declaration");
        fs.mkdirSync(legacyRoot); fs.mkdirSync(otherRoot);
        const sentinel = path.join(taskRoot, "legacy-was-executed");
        const original = writeLegacy(`require('fs').writeFileSync(${JSON.stringify(sentinel)},'bad');\nthrow new Error('legacy never executes');\n${literal}`);
        const retained = writeLegacy(`module.exports={platform:'Retained provider',author:'A',version:'1'};`, undefined, otherRoot);
        const unknown = writeLegacy(`throw new Error('unknown legacy never executes');`);
        const badHash = writeLegacy(`module.exports={platform:'Mismatched filename'};`, `${"0".repeat(64)}.js`);
        const oversized = path.join(legacyRoot, "oversized.js"); fs.writeFileSync(oversized, " ".repeat(32 * 1024 * 1024 + 1));
        let manager = await createManager();
        assert.equal(fs.existsSync(sentinel), false);
        assert.equal(entry(manager, original.id).name, "Readable 'name'");
        assert.equal(entry(manager, original.id).platform, "网易云音乐");
        assert.equal(entry(manager, original.id).sourceHash, original.sourceHash);
        assert.notEqual(original.id, original.sourceHash, "path ID is never the code identity");
        assert.equal(entry(manager, unknown.id).name, "", "an opaque filename delegates to translated UI fallback");
        assert.equal(entry(manager, badHash.id).platform, undefined);
        assert.equal(entry(manager, badHash.id).declaredPlatform, undefined, "failed integrity cannot offer a confirmable declaration");
        assert.match(entry(manager, badHash.id).message, /filename does not match/);
        assert.match(entry(manager, hash(oversized)).message, /accepted size/);
        const providerFile = path.join(taskRoot, "provider.js"); fs.writeFileSync(providerFile, provider());
        await manager.installPluginFromLocalFile(providerFile);
        const alternativeId = "test.registry.alternative";
        const alternate = path.join(taskRoot, "alternate.js"); fs.writeFileSync(alternate, provider("1.0.0", alternativeId));
        await manager.installPluginFromLocalFile(alternate);
        const resolverFile = path.join(taskRoot, "resolver.js"); fs.writeFileSync(resolverFile, resolver);
        await manager.installPluginFromLocalFile(resolverFile);
        const begin = (id, target = providerId, role = "main", confirmedPlatform) => handlers.get("@shared/plugin-manager/begin-retired-migration")({ role }, id, target, confirmedPlatform);
        const complete = (id, target = providerId) => handlers.get("@shared/plugin-manager/complete-retired-migration")({ role: "main" }, id, target);
        const completed = (role = "main") => handlers.get("@shared/plugin-manager/completed-retired-migrations")({ role });
        const scanRetired = manager.readRetiredDirectories;
        manager.readRetiredDirectories = async () => { throw new Error("unrelated directory unavailable"); };
        assert.deepEqual(await completed(), [], "startup without completed migrations does not scan unrelated legacy files");
        manager.readRetiredDirectories = scanRetired;
        for (const role of ["mv", "lrc", "minimode", "extension"]) {
            await assert.rejects(begin(original.id, providerId, role));
            await assert.rejects(handlers.get("@shared/plugin-manager/complete-retired-migration")({ role }, original.id, providerId));
            await assert.rejects(handlers.get("@shared/plugin-manager/remove-retired-plugin")({ role }, original.id));
            await assert.rejects(completed(role));
        }
        for (const id of ["", original.path, {}, null, "a".repeat(65)]) await assert.rejects(begin(id));
        await assert.rejects(begin(original.id, resolverId), /enabled V2 provider/);
        await assert.rejects(begin(original.id, "test.missing"), /enabled V2 provider/);
        await assert.rejects(begin(original.id, "constructor"), /reserved/);
        configuration["private.pluginMeta"] = { [providerId]: { disabled: true } };
        await assert.rejects(begin(original.id), /enabled V2 provider/);
        configuration["private.pluginMeta"] = {};
        await assert.rejects(begin(unknown.id), /migration_identity_unavailable/);
        const wrappedCode = `const LABEL='Wrapped provider'; const VERSION='2.0'; module.exports={platform:LABEL,version:VERSION};
            (()=>{const plugin=module.exports;plugin.search=()=>[];plugin.qualities=['standard'];})();`;
        const wrapped = writeLegacy(wrappedCode);
        await manager.loadAllPlugins();
        assert.equal(entry(manager, wrapped.id).platform, undefined, "wrappers never grant automatic platform ownership");
        assert.equal(entry(manager, wrapped.id).declaredPlatform, "Wrapped provider");
        await assert.rejects(begin(wrapped.id), /migration_identity_unavailable/);
        await assert.rejects(begin(wrapped.id, providerId, "main", "Other platform"), /migration_identity_unavailable/);
        const wrappedDuplicate = writeLegacy(wrappedCode, "wrapped-duplicate.js", otherRoot);
        await assert.rejects(begin(wrapped.id, providerId, "main", "Wrapped provider"), /migration_ambiguous_owner/);
        await manager.loadAllPlugins(); await manager.removeRetiredPlugin(wrappedDuplicate.id);
        for (const confirmation of [null, {}, "constructor", "x".repeat(129), "bad\nplatform"]) {
            await assert.rejects(begin(wrapped.id, providerId, "main", confirmation));
        }
        const wrappedTicket = await begin(wrapped.id, providerId, "main", "Wrapped provider");
        assert.deepEqual(wrappedTicket.aliases, { "Wrapped provider": providerId, [wrapped.sourceHash]: providerId });
        await assert.rejects(begin(wrapped.id, providerId, "main", "Other platform"), /migration_identity_unavailable/);
        assert.deepEqual(await begin(wrapped.id), wrappedTicket, "the confirmed platform remains pinned for retries");
        await complete(wrapped.id);
        writeLegacy(wrappedCode);
        await manager.loadAllPlugins();
        assert.deepEqual(await begin(wrapped.id), wrappedTicket, "unchanged recreated source retains the exact confirmed declaration");
        await complete(wrapped.id);
        assert.equal(fs.existsSync(sentinel), false, "all legacy identification and migration remain syntax-only");
        const duplicate = writeLegacy(`module.exports={platform:'网易云音乐'};`, "duplicate.js", otherRoot);
        await assert.rejects(begin(original.id), /migration_ambiguous_owner/);
        await manager.loadAllPlugins(); await manager.removeRetiredPlugin(duplicate.id);
        const diskChanged = writeLegacy(`module.exports={platform:'Changed'};`, "changed.js");
        await manager.loadAllPlugins();
        const changedTicket = await begin(diskChanged.id);
        fs.appendFileSync(diskChanged.path, "\n// altered");
        await assert.rejects(complete(changedTicket.id), /source changed/);
        await assert.rejects(begin(changedTicket.id), /source changed/);
        fs.writeFileSync(diskChanged.path, diskChanged.code);
        // A journal failure grants no alias and must not keep an in-memory pin.
        const rename = fs.promises.rename;
        fs.promises.rename = async (...args) => {
            if (args[1] === path.join(taskRoot, "retired-plugin-migrations.json")) throw new Error("fixture journal write failed");
            return rename(...args);
        };
        try {
            await assert.rejects(begin(original.id), /journal write failed/);
            assert.equal(manager.retiredMigrations.get(original.id), undefined);
            assert.equal(fs.existsSync(original.path), true);
            assert.deepEqual(fs.readdirSync(taskRoot).filter((name) => name.includes(".tmp")), []);
        } finally { fs.promises.rename = rename; }
        const ticket = await begin(original.id);
        assert.deepEqual(structuredClone(ticket), { id: original.id, targetId: providerId,
            aliases: { "网易云音乐": providerId, [original.sourceHash]: providerId } });
        assert.equal(ticket.aliases[original.id], undefined);
        assert.deepEqual(await begin(original.id), ticket);
        assert.equal(entry(manager, original.id).migrationTargetId, providerId);
        assert.equal(entry(manager, original.id).migrationPending, true);
        assert.equal(fs.existsSync(original.path), true, "begin leaves the old installation intact");
        await assert.rejects(begin(original.id, alternativeId), /pinned/);
        await assert.rejects(complete(original.id, alternativeId), /pinned target/);
        // Simulate renderer failure/restart before acknowledgement.
        manager.host.dispose(); config.offConfigUpdated(manager.onConfigUpdated);
        manager = await createManager();
        assert.equal(entry(manager, original.id).migrationTargetId, providerId);
        assert.deepEqual(await begin(original.id), ticket);
        await assert.rejects(begin(original.id, alternativeId), /pinned/);
        assert.equal(fs.existsSync(`${original.path}.integrity.json`), true);
        configuration["private.pluginMeta"] = { [providerId]: { disabled: true } };
        await assert.rejects(complete(original.id), /enabled V2 provider/);
        configuration["private.pluginMeta"] = {};
        fs.writeFileSync(providerFile, provider().replace('sourceId:"fixture"', 'sourceId:"changed.identity"'));
        await manager.installPluginFromLocalFile(providerFile);
        await assert.rejects(complete(original.id), /target source identity changed/);
        fs.writeFileSync(providerFile, provider()); await manager.installPluginFromLocalFile(providerFile);
        const originalIntegrity = fs.readFileSync(`${original.path}.integrity.json`, "utf8");
        fs.writeFileSync(`${original.path}.integrity.json`, JSON.stringify({ sha256: original.sourceHash, extra: "changed" }));
        await assert.rejects(complete(original.id), /integrity record changed/);
        fs.writeFileSync(`${original.path}.integrity.json`, originalIntegrity);
        // A source link or directory junction can never redirect reads/deletion outside the old root.
        const outsideSource = path.join(external, "outside.js"); fs.writeFileSync(outsideSource, original.code);
        fs.unlinkSync(original.path);
        let linked = false;
        try { fs.symlinkSync(outsideSource, original.path, "file"); linked = true; } catch (error) { if (!["EPERM", "EACCES"].includes(error.code)) throw error; }
        if (linked) {
            await assert.rejects(complete(original.id), /symbolic link/);
            assert.equal(fs.existsSync(outsideSource), true); fs.unlinkSync(original.path);
        }
        fs.writeFileSync(original.path, original.code);
        const originalDirectory = `${legacyRoot}-original`;
        fs.renameSync(legacyRoot, originalDirectory);
        fs.symlinkSync(external, legacyRoot, process.platform === "win32" ? "junction" : "dir");
        await assert.rejects(complete(original.id), /symbolic link/);
        fs.unlinkSync(legacyRoot); fs.renameSync(originalDirectory, legacyRoot);
        // The cleanup intent survives a failure after the script was deleted but before the sidecar.
        const removeFiles = manager.retiredMigrations.removeFiles.bind(manager.retiredMigrations);
        manager.retiredMigrations.removeFiles = async (file) => { await fs.promises.rm(file); throw new Error("fixture sidecar delete failed"); };
        await assert.rejects(complete(original.id), /sidecar delete failed/);
        assert.equal(fs.existsSync(original.path), false);
        assert.equal(fs.existsSync(`${original.path}.integrity.json`), true);
        assert.equal(manager.retiredMigrations.get(original.id).phase, "cleanup");
        manager.retiredMigrations.removeFiles = removeFiles;
        manager.host.dispose(); config.offConfigUpdated(manager.onConfigUpdated);
        manager = await createManager();
        assert.equal(entry(manager, original.id).migrationTargetId, providerId, "missing body stays resumable");
        assert.equal(entry(manager, original.id).migrationPending, true);
        assert.deepEqual(await begin(original.id), ticket);
        assert.equal(await complete(original.id), undefined);
        assert.equal(structuredClone(await complete(original.id)), undefined);
        assert.deepEqual(await begin(original.id), ticket);
        assert.equal(fs.existsSync(`${original.path}.integrity.json`), false);
        assert.equal(entry(manager, original.id), undefined);
        assert.equal(fs.existsSync(retained.path), true);
        assert.equal(fs.existsSync(outsideSource), true);
        assert.ok(manager.plugins.find((plugin) => plugin.id === providerId));
        assert.ok((await completed()).some((item) => item.id === original.id));
        assert.equal((await completed()).some((item) => item.id === diskChanged.id), false, "pending records never authorize replay");
        manager.host.dispose(); config.offConfigUpdated(manager.onConfigUpdated);
        manager = await createManager();
        assert.deepEqual((await completed()).find((item) => item.id === original.id), ticket, "completed tickets survive main restart without legacy files");
        configuration["private.pluginMeta"] = { [providerId]: { disabled: true } };
        assert.deepEqual(await completed(), [], "disabled targets cannot authorize replay");
        configuration["private.pluginMeta"] = {};
        fs.writeFileSync(providerFile, provider().replace('sourceId:"fixture"', 'sourceId:"changed.identity"'));
        await manager.installPluginFromLocalFile(providerFile);
        assert.deepEqual(await completed(), [], "changed source identity cannot authorize replay");
        fs.writeFileSync(providerFile, provider()); await manager.installPluginFromLocalFile(providerFile);
        const completedRecord = manager.retiredMigrations.get(original.id);
        await manager.retiredMigrations.save({ ...completedRecord, targetSourceId: undefined });
        assert.equal((await completed()).some((item) => item.id === original.id), false, "historical records require pinned source identity evidence");
        await manager.retiredMigrations.save(completedRecord);
        const historicalAlias = "User confirmed historical provider";
        await manager.retiredMigrations.save({ ...completedRecord, historicalAliases: [historicalAlias], dataMigrationCompleted: undefined });
        assert.equal((await completed()).find((item) => item.id === original.id).aliases[historicalAlias], providerId,
            "historical completion evidence and user-confirmed aliases remain replayable");
        const historicalOwner = writeLegacy(`module.exports={platform:${JSON.stringify(historicalAlias)}};`, "historical-owner.js", otherRoot);
        assert.equal((await completed()).some((item) => item.id === original.id), false, "historical aliases respect live ownership");
        fs.unlinkSync(historicalOwner.path); fs.unlinkSync(`${historicalOwner.path}.integrity.json`);
        const conflictingPath = path.join(otherRoot, "historical-conflict.js");
        const conflictingRecord = { ...completedRecord, id: hash(conflictingPath), path: conflictingPath,
            targetId: "test.unavailable", targetSourceId: undefined };
        await manager.retiredMigrations.save(conflictingRecord);
        assert.equal((await completed()).some((item) => item.id === original.id), false, "unavailable records still block conflicting alias ownership");
        await manager.retiredMigrations.save({ ...conflictingRecord, platform: "Different historical platform", sourceHash: hash("different source"), historicalAliases: [historicalAlias] });
        assert.equal((await completed()).some((item) => item.id === original.id), false, "historical aliases participate in cross-record conflicts");
        await manager.retiredMigrations.save(completedRecord);
        await manager.retiredMigrations.save({ ...conflictingRecord, platform: "Unrelated historical owner", sourceHash: hash("unrelated source") });
        assert.ok((await completed()).some((item) => item.id === original.id));
        await manager.retiredMigrations.save({ ...completedRecord, platform: alternativeId });
        assert.equal((await completed()).some((item) => item.id === original.id), false, "installed package namespaces cannot be replay aliases");
        await manager.retiredMigrations.save(completedRecord);
        const ambiguousReplay = writeLegacy(`module.exports={platform:${JSON.stringify(completedRecord.platform)}};`, "ambiguous-replay.js", otherRoot);
        assert.equal((await completed()).some((item) => item.id === original.id), false, "current legacy owners block historical replay");
        fs.unlinkSync(ambiguousReplay.path); fs.unlinkSync(`${ambiguousReplay.path}.integrity.json`);
        // Uninstall the alternate target to avoid the pending provider pin's mutation fence.
        await manager.retiredMigrations.save({ ...completedRecord, targetId: alternativeId, targetSourceId: "fixture" });
        await manager.uninstallPlugin(alternativeId);
        assert.equal((await completed()).some((item) => item.id === original.id), false, "removed targets cannot authorize replay");
        await manager.installPluginFromLocalFile(alternate); await manager.retiredMigrations.save(completedRecord);
        assert.deepEqual((await completed()).find((item) => item.id === original.id), ticket);
        // Recreating a completed path needs a fresh begin, never a silent no-op success.
        writeLegacy(original.code);
        await manager.loadAllPlugins();
        assert.equal((await completed()).some((item) => item.id === original.id), false, "recreated legacy installations need explicit migration");
        assert.equal(entry(manager, original.id).migrationTargetId, providerId);
        assert.equal(entry(manager, original.id).migrationPending, false);
        await assert.rejects(complete(original.id), /begin its migration again/);
        assert.deepEqual(await begin(original.id), ticket);
        assert.equal(manager.retiredMigrations.get(original.id).phase, "pinned");
        assert.equal(entry(manager, original.id).migrationPending, true);
        await complete(original.id); assert.equal(fs.existsSync(original.path), false);
        writeLegacy(`module.exports={platform:'Different code at a completed path'};`, path.basename(original.path));
        await manager.loadAllPlugins();
        await assert.rejects(begin(original.id), /migration_identity_unavailable/);
        assert.equal(entry(manager, original.id).migrationPending, false, "completed changed source remains explicitly removable");
        assert.equal(fs.existsSync(original.path), true);
        await manager.removeRetiredPlugin(original.id);
        // A legacy platform equal to the target ID is a valid no-op ownership rewrite.
        const sameOwner = writeLegacy(`module.exports={platform:'${providerId}'};`);
        await manager.loadAllPlugins();
        const sameTicket = await begin(sameOwner.id);
        assert.equal(sameTicket.aliases[providerId], undefined, "no-op platform aliases do not collide with mapper target validation");
        assert.deepEqual(sameTicket.aliases, { [sameOwner.sourceHash]: providerId });
        await complete(sameOwner.id);
        assert.ok(manager.plugins.find((plugin) => plugin.id === providerId));
        // Explicit removal handles broken V2 bodies and only the selected duplicate.
        const v2Root = path.join(taskRoot, "bakamusic-plugins-v2");
        const invalidPath = path.join(v2Root, "invalid.js"); fs.writeFileSync(invalidPath, "broken syntax !");
        await manager.loadAllPlugins(); await manager.removeRetiredPlugin(hash(invalidPath));
        assert.equal(fs.existsSync(invalidPath), false);
        const activePath = manager.plugins.find((plugin) => plugin.id === providerId).path;
        const duplicatePath = path.join(v2Root, "duplicate.js");
        fs.copyFileSync(activePath, duplicatePath); fs.copyFileSync(`${activePath}.integrity.json`, `${duplicatePath}.integrity.json`);
        await manager.loadAllPlugins(); assert.equal(manager.plugins.some((plugin) => plugin.id === providerId), false);
        await manager.removeRetiredPlugin(hash(duplicatePath));
        assert.equal(fs.existsSync(activePath), true);
        assert.ok(manager.plugins.find((plugin) => plugin.id === providerId), "remaining duplicate may load, never gets deleted");
        // Missing files before acknowledgement are rejected rather than treated as completed cleanup.
        fs.unlinkSync(diskChanged.path);
        await assert.rejects(complete(diskChanged.id), /ENOENT/);
        fs.writeFileSync(diskChanged.path, diskChanged.code);
        // An invalid journal cannot silently lose a previously chosen target.
        const journal = path.join(taskRoot, "retired-plugin-migrations.json");
        const previous = fs.readFileSync(journal, "utf8"); fs.writeFileSync(journal, "broken");
        await assert.rejects(new retiredStore.RetiredMigrationStore(taskRoot).setup());
        for (const historicalAliases of [["constructor"], ["__proto__"], ["本地"], [""], ["bad\nowner"], ["x".repeat(129)], ["same", "same"], Array.from({ length: 51 }, (_, index) => `owner${index}`), "invalid"]) {
            const value = JSON.parse(previous); value.records[0].historicalAliases = historicalAliases;
            fs.writeFileSync(journal, JSON.stringify(value));
            await assert.rejects(new retiredStore.RetiredMigrationStore(taskRoot).setup(), /Invalid retired migration journal entry/);
        }
        fs.writeFileSync(journal, previous);
        const lxDirectory = path.join(taskRoot, "bakamusic-lx-plugins"); fs.mkdirSync(lxDirectory);
        const lxOriginal = path.join(lxDirectory, "unverified.js"); fs.writeFileSync(lxOriginal, "throw new Error('LX source is untouched')");
        await manager.loadAllPlugins();
        assert.equal(entry(manager, hash(lxOriginal)).kind, "resolver");
        await manager.removeRetiredPlugin(hash(lxOriginal));
        assert.equal(fs.existsSync(lxOriginal), false, "explicit removal deletes the failed LX original without retrying initialization");
        await manager.loadAllPlugins();
        assert.equal(entry(manager, hash(lxOriginal)), undefined, "removed LX imports do not reappear on reload");
        const pendingRemoval = writeLegacy("module.exports={platform:'Removal preserves library data',name:'Pending removal'};");
        await manager.loadAllPlugins();
        await begin(pendingRemoval.id);
        const libraryPath = path.join(taskRoot, "library-sentinel.json");
        fs.writeFileSync(libraryPath, JSON.stringify({ platform: "Removal preserves library data", id: 42 }));
        const beforeLibrary = fs.readFileSync(libraryPath, "utf8");
        await manager.removeRetiredPlugin(pendingRemoval.id);
        assert.equal(fs.existsSync(pendingRemoval.path), false);
        assert.equal(manager.retiredMigrations.get(pendingRemoval.id).phase, "complete");
        assert.equal(manager.retiredMigrations.get(pendingRemoval.id).dataMigrationCompleted, false);
        assert.equal((await completed()).some((item) => item.id === pendingRemoval.id), false, "explicit removal does not acknowledge a library data migration");
        assert.equal(fs.readFileSync(libraryPath, "utf8"), beforeLibrary, "uninstall never migrates or deletes library data");
        await manager.loadAllPlugins();
        assert.equal(entry(manager, pendingRemoval.id), undefined, "the closed migration pin never resurrects the removed row");
        console.log("retired-registry: static names, literal ownership, path/hash separation, main-only clone-safe IPC, durable pins, retry cleanup, target/source/path rejection and exact removal passed");
    } finally {
        const stopped = managers.map((manager) => {
            const child = manager.host.child; return child && child.exitCode === null ? once(child, "exit") : Promise.resolve();
        });
        app.emit("before-quit"); await Promise.allSettled(stopped);
        fs.rmSync(taskRoot, { recursive: true, force: true }); fs.rmSync(external, { recursive: true, force: true });
    }
}
if (require.main === module) main().catch((error) => { console.error(error); process.exitCode = 1; });
