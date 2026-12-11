import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import test from "node:test";
import ts from "typescript";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const bridge = read("../../tauri-bridge/install.ts");
const file = ts.createSourceFile("install.ts", bridge, ts.ScriptTarget.Latest, true);
const drag = file.statements.find((node) => ts.isFunctionDeclaration(node)
    && node.name?.text === "setupFramelessWindowDrag");
assert.ok(drag);
const code = ts.transpileModule(drag.getText(file), {
    compilerOptions: { target: ts.ScriptTarget.ES2022 },
}).outputText;

function harness(label, desktop = true) {
    const listeners = new Map();
    let drags = 0;
    let maximizes = 0;
    const context = vm.createContext({
        document: { addEventListener: (name, handler) => listeners.set(name, handler) },
        isTauriRuntime: () => desktop,
        getCurrentWindow: () => ({
            startDragging: () => { drags++; return Promise.resolve(); },
            toggleMaximize: () => { maximizes++; return Promise.resolve(); },
        }),
    });
    vm.runInContext(code, context);
    context.setupFramelessWindowDrag(label);
    return {
        listeners,
        drags: () => drags,
        maximizes: () => maximizes,
        fire(name, { inside = true, control, button = 0, detail = 1 } = {}) {
            listeners.get(name)?.({ button, detail, target: {
                closest(selector) {
                    if (selector === ".minimode-page-container") return inside && label === "minimode";
                    if (selector === ".header-container") return inside && label === "main";
                    return control && selector.split(",").includes(control);
                },
            } });
        },
    };
}

test("mini background delegates to native drag once without reading screen coordinates", () => {
    const mini = harness("minimode");
    mini.fire("mousedown");
    assert.equal(mini.drags(), 1);
    assert.doesNotMatch(read("./index.tsx"), /getCurrentWindowBounds|setCurrentWindowBounds|onPointer(?:Down|Move|Up)/);
});

test("mini controls, outside targets, secondary buttons and second clicks do not drag", () => {
    const mini = harness("minimode");
    for (const control of ["button", "a", "input", "[role=\"button\"]", "[data-no-drag=\"true\"]"]) {
        mini.fire("mousedown", { control });
    }
    mini.fire("mousedown", { inside: false });
    mini.fire("mousedown", { button: 2 });
    mini.fire("mousedown", { detail: 2 });
    assert.equal(mini.drags(), 0);
    assert.match(read("./index.tsx"), /onDoubleClick=\{openMainWindow\}/);
});

test("main titlebar behavior and lyric custom dragging remain independent", () => {
    const main = harness("main");
    main.fire("mousedown");
    main.fire("dblclick");
    main.fire("dblclick", { control: "button" });
    assert.equal(main.drags(), 1);
    assert.equal(main.maximizes(), 1);
    assert.equal(harness("lyrics").listeners.size, 0);
    const web = harness("minimode", false);
    web.fire("mousedown");
    assert.equal(web.drags(), 0);
});

test("mini window starts hidden with transparent backing and no native shadow", () => {
    const host = read("../../../src-tauri/src/lib.rs");
    const mini = host.slice(host.indexOf('        "minimode" => {'), host.indexOf('_ => Err(format!("Unknown auxiliary'));
    for (const setting of [".transparent(true)", ".background_color(tauri::window::Color(0, 0, 0, 0))", ".shadow(false)", ".visible(false)"]) {
        assert.ok(mini.includes(setting), setting);
    }
    assert.match(read("../../../minimode.html"), /html, body, #root\s*\{[^}]*background: transparent/);
    const preparation = host.slice(host.indexOf("let mini_handle ="), host.indexOf("let mini_handle =") + 900);
    assert.match(preparation, /spawn_blocking/);
    assert.match(preparation, /ensure_aux_window\(&mini_handle, "minimode"\)/);
    assert.doesNotMatch(preparation, /\.show\(/);
    assert.ok(host.indexOf("CREATION.lock()") < host.indexOf("if let Some(existing) = app.get_webview_window(label)"));
});
