/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone behavioral harness. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const ts = require("typescript");

// Execute the production component with controlled hooks and UI boundaries.
// Virtualization exposes two rows, so the large-list assertion also detects
// accidental whole-list row construction before the virtual window is applied.
function createHarness(field = "custom", direction = "asc") {
    const slots = [];
    let cursor = 0;
    let virtualData;
    let contextMenu;
    const played = [];
    const next = [];
    const noop = () => undefined;
    const stub = new Proxy(noop, { get: (_, key) => key === "__esModule" ? true : stub });
    const hotkeys = Object.assign(noop, { ctrl: false, shift: false });
    const react = {
        memo: (component) => component,
        useCallback: (callback) => callback,
        useMemo: (factory) => factory(),
        useEffect: noop,
        useRef: (initial) => {
            const index = cursor++;
            return slots[index] ??= { current: initial };
        },
        useState: (initial) => {
            const index = cursor++;
            if (!(index in slots)) slots[index] = typeof initial === "function" ? initial() : initial;
            return [slots[index], (value) => {
                slots[index] = typeof value === "function" ? value(slots[index]) : value;
            }];
        },
    };
    const overrides = {
        react,
        "react/jsx-runtime": require("react/jsx-runtime"),
        "hotkeys-js": { __esModule: true, default: hotkeys },
        "@/common/constant": { RequestStateCode: { FINISHED: 2 }, qualityKeys: [], localPluginName: "local" },
        "@/common/media-util": { getMediaPrimaryKey: (item) => `${item.platform}:${item.id}`, isSameMedia: (a, b) => a.id === b.id },
        "@shared/app-config/renderer": { __esModule: true, default: { getConfig: () => "normal" } },
        "@/shared/i18n/renderer": { i18n: { t: (key) => key } },
        "@shared/plugin-manager/renderer": { __esModule: true, default: { getMediaQualityKeys: () => [] }, usePluginRegistryState: noop },
        "@renderer/core/track-player/hooks": { useCurrentMusic: () => null },
        "@/renderer/utils/get-compact-artwork-src": { __esModule: true, default: noop },
        "@/renderer/utils/music-quality-metadata": { getBestMusicQualityInfo: noop },
        "@/renderer/utils/is-local-music": { __esModule: true, default: () => false },
        "@/renderer/core/downloader": { __esModule: true, default: { isDownloaded: () => false } },
        "../ContextMenu": { showContextMenu: (menu) => {
            contextMenu = menu;
        } },
        "@renderer/core/track-player": { __esModule: true, default: {
            playMusic: (item) => played.push({ item }),
            playMusicWithReplaceQueue: (queue, item) => played.push({ queue, item }),
            addNext: (items) => next.push(items),
        } },
        "@/hooks/useVirtualList": { __esModule: true, default: ({ data }) => {
            virtualData = data;
            return { totalHeight: data.length * 84, virtualItems: data.slice(0, 2).map((dataItem, rowIndex) => ({ dataItem, rowIndex, top: rowIndex * 84 })) };
        } },
    };
    const filename = path.join(__dirname, "../src/renderer/components/MusicList/index.tsx");
    const compiled = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
        compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX, target: ts.ScriptTarget.ES2021 },
        fileName: filename,
    }).outputText;
    const exports = {};
    vm.runInNewContext(compiled, {
        exports,
        require: (specifier) => {
            assert.notEqual(specifier, "@tanstack/react-table", "card lists must not build a full table model");
            return overrides[specifier] ?? stub;
        },
        localStorage: { getItem: (key) => key.includes("Direction") ? direction : field },
    }, { filename });
    return {
        render: (props) => {
            cursor = 0; return exports.default(props);
        },
        hotkeys, played, next,
        data: () => virtualData,
        menu: () => contextMenu,
    };
}
function findAll(node, className, found = []) {
    if (Array.isArray(node)) node.forEach((child) => findAll(child, className, found));
    else if (node && typeof node === "object") {
        if (node.props?.className === className) found.push(node);
        findAll(node.props?.children, className, found);
    }
    return found;
}
const alpha = { id: "a", platform: "test", title: "Alpha" };
const beta = { id: "b", platform: "test", title: "Beta" };
const gamma = { id: "c", platform: "test", title: "Gamma" };
const items = [gamma, alpha, beta];
const sorted = createHarness("title", "asc");
const props = { musicList: items, doubleClickBehavior: "replace", enableDrag: true };
let tree = sorted.render(props);
assert.deepEqual(Array.from(sorted.data()), [alpha, beta, gamma]);
let cards = findAll(tree, "music-list-card");
assert.equal(cards.length, 2);
assert.equal(cards[0].props.draggable, false);
cards[1].props.onDoubleClick();
assert.equal(sorted.played[0].item, beta);
assert.equal(sorted.played[0].queue, sorted.data(), "queue should reuse the already sorted items");
// Ctrl-select in reverse order; context actions preserve displayed row order.
cards[1].props.onClick();
tree = sorted.render(props);
cards = findAll(tree, "music-list-card");
sorted.hotkeys.ctrl = true;
cards[0].props.onClick();
tree = sorted.render(props);
cards = findAll(tree, "music-list-card");
cards[0].props.onContextMenu({ preventDefault: () => undefined, clientX: 1, clientY: 2 });
sorted.menu().menuItems.find((item) => item.title === "music_list_context_menu.next_play").onClick();
assert.deepEqual(Array.from(sorted.next[0]), [alpha, beta]);

// Replacing input must update both rendered rows and click-time queue contents.
const replacement = { ...alpha, id: "replacement", title: "Aardvark" };
tree = sorted.render({ ...props, musicList: [beta, replacement] });
findAll(tree, "music-list-card")[0].props.onDoubleClick();
assert.equal(sorted.played[1].item, replacement);
assert.equal(sorted.played[1].queue, sorted.data());
assert.deepEqual(Array.from(sorted.played[1].queue), [replacement, beta]);
const descending = createHarness("title", "desc");
descending.render(props);
assert.deepEqual(Array.from(descending.data()), [gamma, beta, alpha]);

const custom = createHarness();
let reordered;
tree = custom.render({ musicList: items, enableDrag: true, onDragEnd: (result) => {
    reordered = result;
} });
cards = findAll(tree, "music-list-card");
assert.equal(custom.data(), items);
assert.equal(cards[0].props.draggable, true);
cards[0].props.onDoubleClick();
assert.equal(custom.played[0].item, gamma);
// DragReceiver is a boundary component; exercise the production callback it receives.
function findDrop(node) {
    if (Array.isArray(node)) return node.map(findDrop).find(Boolean);
    if (!node || typeof node !== "object") return undefined;
    return node.props?.onDrop ?? findDrop(node.props?.children);
}
findDrop(tree)(0, 3);
assert.deepEqual(Array.from(reordered), [alpha, beta, gamma]);

let indexedReads = 0;
const largeList = new Proxy(Array.from({ length: 50000 }, (_, index) => ({ ...alpha, id: String(index) })), {
    get: (target, key, receiver) => {
        if (typeof key === "string" && /^\d+$/.test(key)) indexedReads++;
        return Reflect.get(target, key, receiver);
    },
});
const large = createHarness();
tree = large.render({ musicList: largeList });
assert.equal(large.data(), largeList);
assert.equal(findAll(tree, "music-list-card").length, 2);
assert.equal(indexedReads, 2, "preparing a virtualized custom-order list should only read visible items");
console.log("music-list-model: sorting, visible rows, selection, queue identity, drag and bounded preparation passed");
