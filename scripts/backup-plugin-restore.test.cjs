const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

// Exercise actual file/WebDAV page handlers, including partial plugin failures.
const events = [];
const urls = ["https://fixture.test/a.js", "https://fixture.test/b.js", "https://fixture.test/a.js"];
let exported;
let downloads = 0;
const esm = (value) => ({ __esModule: true, default: value });
const translation = { t: (key, values) => ({ key, values }) };
const mocks = {
    "react": { useRef: (value) => ({ current: value }), useState: (value) => [value, () => {}] },
    "react/jsx-runtime": require("react/jsx-runtime"),
    "react-i18next": { useTranslation: () => translation },
    "react-toastify": { toast: Object.fromEntries(["success", "warn", "error"].map((kind) => [kind, (message) => events.push([kind, message])])) },
    "@shared/app-config/renderer": esm({ getConfig: (key) => key === "backup.resumeBehavior" ? "append" : "configured" }),
    "@/common/error-util": { getErrorMessage: (error) => error.message },
    "@shared/utils/renderer": {
        dialogUtil: {
            showOpenDialog: async () => ({ canceled: false, filePaths: ["fixture.json"] }),
            showSaveDialog: async () => ({ canceled: false, filePath: "output.json" }),
        },
        fsUtil: { readFile: async () => "fixture-backup", writeFile: async (...args) => events.push(["write", ...args]) },
    },
    "@shared/plugin-manager/renderer": esm({
        getPlugins: () => [
            { id: "test.provider", srcUrl: " https://fixture.test/a.js ", version: "1.2.3" },
            { id: "test.resolver", srcUrl: "https://fixture.test/b.js", version: "2.0.0" },
            { id: "test.local", version: "1.0.0" },
        ],
        installPluginFromRemote: async (url) => {
            downloads++;
            events.push(["install", url]);
            if (url.endsWith("b.js")) throw new Error("offline");
        },
    }),
    "@shared/backup/renderer": esm({ restoreFromWebdav: async () => "fixture-backup", backupToWebdav: async (...args) => events.push(["webdav", ...args]) }),
    "@/renderer/core/music-sheet": esm({ frontend: { exportAllSheetDetails: async () => ["sheet"] } }),
    "@/renderer/core/backup-resume": {
        ...esm({ resume: async (...args) => {
            events.push(["restore", ...args]);
            return { musicSheets: ["sheet"], plugins: urls.map((srcUrl) => ({ srcUrl, version: "1.0.0" })) };
        } }),
        createBackupPayload: (...args) => { exported = args; return "serialized"; },
    },
    "@/renderer/core/backup-resume/format": { createBackupFileName: () => "backup.json" },
};
const filename = path.join(__dirname, "../src/renderer/pages/main-page/views/setting-view/routers/Backup/index.tsx");
const output = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX, esModuleInterop: true },
}).outputText;
const compiled = { exports: {} };
new Function("require", "module", "exports", output)((name) => mocks[name] ?? esm(() => {}), compiled, compiled.exports);
const buttons = [];
function visit(node) {
    if (Array.isArray(node)) return node.forEach(visit);
    if (!node || typeof node !== "object") return;
    if (node.props?.label?.key?.startsWith("settings.backup.") && node.props.onClick) buttons.push(node);
    visit(node.props?.children);
}

async function main() {
    visit(compiled.exports.default());
    assert.equal(buttons.length, 4);
    for (const button of buttons.filter((item) => item.props.label.key.endsWith("resume_music_sheet"))) {
        events.length = 0;
        downloads = 0;
        const operation = button.props.onClick();
        await button.props.onClick();
        await operation;
        assert.equal(downloads, 2, "duplicate saved URLs and concurrent clicks do not repeat installation");
        assert.deepEqual(events.filter(([kind]) => kind === "restore"), [["restore", "fixture-backup", false]]);
        assert.deepEqual(events.filter(([kind]) => kind === "install").map(([, url]) => url), [...new Set(urls)]);
        assert.equal(events.find(([kind]) => kind === "warn")[1].values.count, 1);
        assert.equal(events.some(([kind]) => kind === "success"), false, "partial plugin failure must remain visible");
    }
    for (const button of buttons.filter((item) => item.props.label.key.endsWith("backup_music_sheet"))) {
        await button.props.onClick();
        assert.deepEqual(exported[0], ["sheet"]);
        assert.deepEqual(exported[2], [
            { srcUrl: "https://fixture.test/a.js", version: "1.2.3" },
            { srcUrl: "https://fixture.test/b.js", version: "2.0.0" },
        ]);
    }
    console.log("backup-plugin-restore: file/WebDAV metadata, partial failure, URL deduplication and operation lock passed");
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
