import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export function nextBuildVersion(version) {
    const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?$/.exec(version);
    if (!match) {
        throw new Error(`Unsupported build version: ${version}`);
    }
    const [, major, minor, patch, prerelease] = match;
    if (prerelease) {
        const parts = prerelease.split(".");
        const last = parts.at(-1);
        if (/^\d+$/.test(last)) {
            parts[parts.length - 1] = String(BigInt(last) + 1n);
        } else {
            parts.push("1");
        }
        return `${major}.${minor}.${patch}-${parts.join(".")}`;
    }
    return `${major}.${minor}.${BigInt(patch) + 1n}`;
}

export function bumpBuildVersion(root) {
    const originals = new Map();
    const changes = new Map();
    const read = (file) => {
        const content = fs.readFileSync(path.join(root, file), "utf8");
        originals.set(file, content);
        return content;
    };
    const pkg = JSON.parse(read("package.json"));
    const previous = pkg.version;
    const version = nextBuildVersion(previous);
    const json = (file, update) => {
        const text = originals.get(file) ?? read(file);
        const value = JSON.parse(text);
        update(value);
        changes.set(file, `${JSON.stringify(value, null, 2)}\n`);
    };
    const assertVersion = (actual, file) => {
        if (actual !== previous) {
            throw new Error(`Version mismatch in ${file}: expected ${previous}, received ${actual}`);
        }
    };
    json("package.json", value => { value.version = version; });
    json("package-lock.json", value => {
        assertVersion(value.version, "package-lock.json");
        assertVersion(value.packages?.[""]?.version, "package-lock.json root");
        value.version = value.packages[""].version = version;
    });
    json("src-tauri/tauri.conf.json", value => {
        assertVersion(value.version, "tauri.conf.json");
        value.version = version;
    });
    const cargo = read("Cargo.toml");
    const workspace = /(\[workspace\.package\][\s\S]*?^version\s*=\s*")([^"]+)(")/m;
    const cargoVersion = workspace.exec(cargo);
    assertVersion(cargoVersion?.[2], "Cargo.toml workspace");
    changes.set("Cargo.toml", cargo.replace(workspace, (_, before, old, after) => before + version + after));
    const lock = read("Cargo.lock");
    let workspaceCount = 0;
    const lockUpdate = lock.replace(/\[\[package\]\][\s\S]*?(?=\[\[package\]\]|$)/g, block => {
        const name = /^name = "([^"]+)"/m.exec(block)?.[1];
        // Only path/workspace packages at the application version. Never change
        // registry/git dependencies, including similarly named dependencies.
        if (!name?.startsWith("baka-") || /^source = /m.test(block)) {
            return block;
        }
        const lockedVersion = /^version = "([^"]+)"/m.exec(block)?.[1];
        if (lockedVersion !== previous) {
            return block;
        }
        workspaceCount++;
        return block.replace(/^version = "[^"]+"/m, `version = "${version}"`);
    });
    if (!workspaceCount) {
        throw new Error("Cargo.lock has no matching workspace package versions");
    }
    changes.set("Cargo.lock", lockUpdate);
    const bridge = read("src/tauri-bridge/install.ts");
    const bridgePattern = /(appVersion:\s*")([^"]+)(")/;
    assertVersion(bridgePattern.exec(bridge)?.[2], "install.ts fallback");
    changes.set("src/tauri-bridge/install.ts", bridge.replace(bridgePattern, (_, before, old, after) => before + version + after));
    // Validate all inputs before writing any of the synchronized sources.
    try {
        for (const [file, text] of changes) {
            fs.writeFileSync(path.join(root, file), text);
        }
    } catch (error) {
        for (const [file, text] of originals) {
            fs.writeFileSync(path.join(root, file), text);
        }
        throw error;
    }
    console.log(`[build-version] ${previous} -> ${version}`);
    return version;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
    bumpBuildVersion(path.resolve(path.dirname(fileURLToPath(import.meta.url)), ".."));
}
