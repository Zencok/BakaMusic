import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const resourcesDir = path.join(rootDir, "src-tauri", "resources");

// The media engine and AV3A assets are linked into the host. Stage licenses
// without downloading external decoders.
fs.mkdirSync(resourcesDir, { recursive: true });
if (fs.lstatSync(resourcesDir).isSymbolicLink()) {
    throw new Error("Release resources must be a regular workspace directory");
}
for (const name of ["mpv", "baka-mpv-worker", "baka-mpv-worker.exe", "mpv-runtime-manifest.json"]) {
    const target = path.resolve(resourcesDir, name);
    if (path.dirname(target) !== resourcesDir) {
        throw new Error("Release resource cleanup escaped its destination");
    }
    fs.rmSync(target, { recursive: true, force: true });
}
const licenseDir = path.join(resourcesDir, "licenses");
fs.mkdirSync(licenseDir, { recursive: true });
for (const name of ["LICENSE", "THIRD_PARTY_NOTICES.md"]) {
    const source = path.join(rootDir, name);
    if (fs.existsSync(source)) fs.copyFileSync(source, path.join(licenseDir, name));
}
for (const name of fs.readdirSync(path.join(rootDir, "licenses"))) {
    const source = path.join(rootDir, "licenses", name);
    if (fs.statSync(source).isFile()) fs.copyFileSync(source, path.join(licenseDir, name));
}
console.log("[prepare-release] Staged native application licenses");
