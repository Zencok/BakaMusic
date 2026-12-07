import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const resourcesDir = path.join(rootDir, "src-tauri", "resources");

function platformArchDir() {
    const osName = process.platform === "win32"
        ? "win32"
        : process.platform === "darwin"
            ? "darwin"
            : "linux";
    const archName = process.arch === "arm64" ? "arm64" : "x64";
    return `${osName}-${archName}`;
}

function main() {
    console.log("[prepare-release] Building release baka-mpv-worker...");
    execFileSync("cargo", ["build", "--release", "-p", "baka-mpv-worker"], {
        cwd: rootDir,
        stdio: "inherit",
    });

    fs.rmSync(resourcesDir, { recursive: true, force: true });
    fs.mkdirSync(resourcesDir, { recursive: true });
    fs.writeFileSync(
        path.join(resourcesDir, ".gitkeep"),
        "# Populated at release build time by scripts/prepare-release-resources.mjs\n",
    );

    const workerBin = process.platform === "win32" ? "baka-mpv-worker.exe" : "baka-mpv-worker";
    const workerSrc = path.join(rootDir, "target", "release", workerBin);
    if (!fs.existsSync(workerSrc)) {
        throw new Error(`Missing built worker binary at ${workerSrc}`);
    }
    fs.copyFileSync(workerSrc, path.join(resourcesDir, workerBin));

    const manifestSrc = path.join(rootDir, "res", "mpv-runtime-manifest.json");
    if (fs.existsSync(manifestSrc)) {
        fs.copyFileSync(manifestSrc, path.join(resourcesDir, "mpv-runtime-manifest.json"));
    }

    const plat = platformArchDir();
    const mpvRuntimeSrc = path.join(rootDir, "res", ".runtime", "mpv", plat);
    const mpvRuntimeDst = path.join(resourcesDir, "mpv", plat);
    if (fs.existsSync(mpvRuntimeSrc)) {
        fs.cpSync(mpvRuntimeSrc, mpvRuntimeDst, { recursive: true });
        console.log(`[prepare-release] Staged mpv runtime from ${mpvRuntimeSrc}`);
    } else {
        console.warn(`[prepare-release] Warning: mpv runtime directory not found at ${mpvRuntimeSrc}`);
    }

    console.log(`[prepare-release] Staged release resources in ${resourcesDir}`);
}

main();
