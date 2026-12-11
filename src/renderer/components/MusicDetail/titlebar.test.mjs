import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

const dragRegion = "data-tauri-drag-region";
const opening = (element) => element.openingElement ?? element;
const tag = (element) => opening(element).tagName.getText();

function source(path) {
    return ts.createSourceFile(path, readFileSync(new URL(path, import.meta.url), "utf8"), ts.ScriptTarget.Latest, true);
}

function elements(root) {
    const found = [];
    function visit(node) {
        if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node)) found.push(node);
        ts.forEachChild(node, visit);
    }
    visit(root);
    return found;
}

function attribute(element, name) {
    const prop = opening(element).attributes.properties.find((entry) => entry.name?.text === name);
    const value = prop?.initializer;
    return prop && (value?.text ?? value?.expression?.text ?? value?.expression?.getText() ?? "true");
}

function byClass(root, className) {
    const element = elements(root).find((node) => attribute(node, "className") === className);
    assert.ok(element, `Missing .${className}`);
    return element;
}

function componentRoot(file, name) {
    const component = file.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === name);
    const returned = component?.body?.statements.find(ts.isReturnStatement);
    assert.ok(returned, `Missing JSX return for ${name}`);
    return elements(returned)[0];
}

function assertWindowControls(file, bar) {
    const controls = elements(bar).filter((node) => attribute(node, "onClick"));
    const icons = controls.map((control) => {
        const parts = elements(control);
        const icon = parts.map((node) => attribute(node, "iconName")).find(Boolean);
        const host = /^[A-Z]/.test(tag(control)) ? componentRoot(file, tag(control)) : control;
        assert.ok(tag(host) === "button" || attribute(host, "role") === "button", `${icon} needs button semantics`);
        for (const node of new Set([...parts, ...elements(host)])) {
            assert.ok([undefined, "false"].includes(attribute(node, dragRegion)), `${icon} must not start dragging`);
        }
        return icon;
    });
    assert.deepEqual(icons.sort(), ["minus", "square", "x-mark"]);
}

test("default playback titlebar gaps inherit native drag, but its window controls do not", () => {
    const file = source("./index.tsx");
    const slot = byClass(componentRoot(file, "MusicDetail"), "music-detail-topbar-slot");
    const row = byClass(slot, "music-detail-topbar");
    const controls = byClass(row, "music-detail-topbar-right");
    assert.equal(attribute(slot, dragRegion), "deep");
    for (const gap of [row, byClass(row, "music-detail-topbar-left"), controls]) {
        assert.equal(tag(gap), "div");
        assert.equal(attribute(gap, "role"), undefined);
        assert.ok([undefined, "deep"].includes(attribute(gap, dragRegion)), `${attribute(gap, "className")} blocks drag`);
    }
    assertWindowControls(file, controls);
});

test("classic playback titlebar is a native drag surface, but its window controls are not", () => {
    const file = source("./widgets/ClassicAmlLDetail/index.tsx");
    const layout = componentRoot(file, "ClassicAmlLDetail");
    assert.ok(elements(layout).some((node) => tag(node) === "ClassicWindowControls"));
    const bar = componentRoot(file, "ClassicWindowControls");
    assert.ok(["", "true", "deep"].includes(attribute(bar, dragRegion)), "Blank classic titlebar must start dragging");
    assertWindowControls(file, bar);
});

test("animated playback content stays out of WebView2 native drag geometry", () => {
    for (const path of ["./index.scss", "./widgets/ClassicAmlLDetail/index.scss"]) {
        const styles = readFileSync(new URL(path, import.meta.url), "utf8");
        assert.doesNotMatch(styles, /^\.(?:music-detail--container|classic-amll-layout|classic-amll-lyric)\s*\{[^{}]*\bapp-region\s*:\s*(?:no-)?drag\b/m);
        assert.doesNotMatch(styles, /&\s+\*\s*\{[^{}]*\bapp-region\s*:\s*(?:no-)?drag\b/);
    }
});
