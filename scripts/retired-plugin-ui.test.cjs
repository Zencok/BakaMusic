const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const ts = require("typescript");

const filename = path.resolve(__dirname, "../src/renderer/pages/main-page/views/plugin-manager-view/components/retired-plugins/index.tsx");
const jsx = (type, props) => ({ type, props });
let confirmation;
const removed = [];
const released = [];
const migrations = [];
let stateOverrides = [];
let stateIndex = 0;
const output = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2022, esModuleInterop: false },
}).outputText;
const moduleValue = { exports: {} };
vm.runInNewContext(output, {
    exports: moduleValue.exports, module: moduleValue,
    require(name) {
        if (name === "react/jsx-runtime") return { jsx, jsxs: jsx };
        if (name === "react") return { useRef: (current) => ({ current }), useState: (value) => [stateOverrides[stateIndex++] ?? value, () => {}] };
        if (name === "react-i18next") return { useTranslation: () => ({ t: (key, options) => key + (options ? `:${JSON.stringify(options)}` : "") }) };
        if (name === "@headlessui/react") return { Listbox: {} };
        if (name === "react-toastify") return { toast: { success() {} } };
        if (name.endsWith("useAppConfig")) return { default: () => ({}) };
        if (name.endsWith("/Modal")) return { hideModal() {}, showModal: (_type, props) => { confirmation = props; } };
        if (name.endsWith("/SvgAsset")) return { default: "svg" };
        if (name.endsWith("core/plugin-migration")) return {
            releaseSuspendedPluginMigrationForRemoval: (id) => released.push(id),
            migratePluginData: async (aliases) => { migrations.push(["migrate", aliases]); },
        };
        if (name.endsWith("plugin-manager/renderer")) return { default: {
            removeRetiredPlugin: async (id) => { removed.push(id); },
            beginRetiredMigration: async (id, targetId, confirmedPlatform) => {
                migrations.push(["begin", id, targetId, confirmedPlatform]);
                return { id, targetId, aliases: { "Declared provider": targetId } };
            },
            completeRetiredMigration: async (id, targetId) => { migrations.push(["complete", id, targetId]); },
        } };
        if (name.endsWith(".scss")) return {};
        throw new Error(`Unexpected dependency: ${name}`);
    },
});
function nodes(root) {
    if (!root || typeof root !== "object") return [];
    if (Array.isArray(root)) return root.flatMap(nodes);
    return [root, ...nodes(root.props?.children)];
}
async function main() {
    for (const reason of ["legacy_format", "invalid_v2", "duplicate_id"]) {
        let operation;
        stateIndex = 0;
        const plugin = { id: reason, name: "", reason, migrationPending: true, migrationTargetId: "replacement" };
        const tree = moduleValue.exports.default({ plugins: [], retiredPlugins: [plugin], runMutation(fn) { operation = fn(); return operation; } });
        const head = nodes(tree).find((node) => node.props?.className === "retired-plugin-head");
        const remove = nodes(head).filter((node) => node.type === "button");
        assert.equal(remove.length, 1, "every retired row has a visible header removal button without expanding migration");
        assert.equal(remove[0].props.disabled, false);
        assert.match(remove[0].props["aria-label"], /unnamed_old_plugin/);
        remove[0].props.onClick();
        assert.equal(removed.includes(reason), false, "requesting removal first asks for confirmation");
        confirmation.onConfirm();
        await operation;
        assert.equal(removed.at(-1), reason);
        assert.equal(released.at(-1), "replacement", "only successful removal releases the suspended migration");
    }
    for (const verified of [false, true]) {
        migrations.length = 0;
        confirmation = undefined;
        let operation;
        const plugin = { id: "legacy", name: "Old provider", reason: "legacy_format", declaredPlatform: "Declared provider",
            ...(verified ? { platform: "Declared provider" } : {}) };
        const target = { id: "replacement", name: "New provider", kind: "provider" };
        stateIndex = 0;
        stateOverrides = [plugin.id, { [plugin.id]: target.id }];
        const tree = moduleValue.exports.default({ plugins: [target], retiredPlugins: [plugin], runMutation(fn) { operation = fn(); return operation; } });
        const button = nodes(tree).find((node) => node.type === "button" && node.props.children === "plugin_management_page.confirm_migration");
        assert.ok(button, "the expanded legacy row exposes a migration confirmation action");
        assert.equal(button.props.disabled, false);
        button.props.onClick();
        assert.equal(migrations.length, 0, "opening the confirmation cannot begin migration or touch saved data");
        assert.ok(confirmation);
        if (!verified) {
            assert.match(confirmation.content, /migration_declared_platform_confirm/);
            assert.match(confirmation.content, /Declared provider/);
        } else {
            assert.doesNotMatch(confirmation.content, /migration_declared_platform_confirm/);
        }
        confirmation.onConfirm();
        await operation;
        assert.deepEqual(migrations, [
            ["begin", plugin.id, target.id, verified ? undefined : plugin.declaredPlatform],
            ["migrate", { "Declared provider": target.id }],
            ["complete", plugin.id, target.id],
        ], "only explicit user confirmation forwards an unverified declaration, then data migration precedes cleanup");
    }
    console.log("Retired plugin UI: confirmed header removal and declared-platform confirmation before migration and cleanup passed.");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
