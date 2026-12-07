import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const resourcesDir = path.join(rootDir, "src-tauri", "resources");

function resolvePlatformArch() {
    const arg = process.argv.find((a) => a.startsWith("--platform="));
    if (arg) {
        return arg.slice("--platform=".length);
    }
    const osName = process.platform === "win32"
        ? "win32"
        : process.platform === "darwin"
            ? "darwin"
            : "linux";
    const archName = process.arch === "arm64" ? "arm64" : "x64";
    return `${osName}-${archName}`;
}

async function ensureMpvRuntime(plat) {
    const mpvRuntimeDir = path.join(rootDir, "res", ".runtime", "mpv", plat);
    if (fs.existsSync(mpvRuntimeDir) && fs.readdirSync(mpvRuntimeDir).length > 0) {
        return mpvRuntimeDir;
    }

    const shouldDownload = process.argv.includes("--download-runtime") || process.env.CI === "true";
    if (!shouldDownload) {
        console.warn(`[prepare-release] mpv runtime not found at ${mpvRuntimeDir} (pass --download-runtime to fetch from manifest)`);
        return null;
    }

    const manifestPath = path.join(rootDir, "res", "mpv-runtime-manifest.json");
    const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    const entry = manifest?.mpv?.platforms?.[plat];
    if (!entry?.url || !entry?.sha256) {
        throw new Error(`No verified mpv-libre-runtime entry for platform '${plat}' in manifest`);
    }

    console.log(`[prepare-release] Downloading mpv-libre-runtime for ${plat}...`);
    const resp = await fetch(entry.url);
    if (!resp.ok) {
        throw new Error(`Failed to download ${entry.url}: HTTP ${resp.status}`);
    }
    const archiveBuf = Buffer.from(await resp.arrayBuffer());
    const digest = crypto.createHash("sha256").update(archiveBuf).digest("hex");
    if (digest.toLowerCase() !== entry.sha256.toLowerCase()) {
        throw new Error(`SHA-256 mismatch for ${plat}: expected ${entry.sha256}, got ${digest}`);
    }

    const tmpDir = path.join(rootDir, "res", ".runtime", "_download_tmp");
    fs.rmSync(tmpDir, { recursive: true, force: true });
    fs.mkdirSync(tmpDir, { recursive: true });
    const archiveName = path.basename(new URL(entry.url).pathname);
    const archivePath = path.join(tmpDir, archiveName);
    fs.writeFileSync(archivePath, archiveBuf);

    fs.rmSync(mpvRuntimeDir, { recursive: true, force: true });
    fs.mkdirSync(mpvRuntimeDir, { recursive: true });

    if (archiveName.endsWith(".7z")) {
        execFileSync("7z", ["x", "-y", `-o${mpvRuntimeDir}`, archivePath], { stdio: "inherit" });
    } else if (archiveName.endsWith(".tar.xz")) {
        execFileSync("tar", ["-xJf", archivePath, "-C", mpvRuntimeDir], { stdio: "inherit" });
    } else {
        throw new Error(`Unsupported runtime archive format: ${archiveName}`);
    }

    fs.rmSync(tmpDir, { recursive: true, force: true });
    console.log(`[prepare-release] Verified & extracted mpv runtime to ${mpvRuntimeDir}`);
    return mpvRuntimeDir;
}

async function main() {
    const plat = resolvePlatformArch();
    const targetTripleArg = process.argv.find((a) => a.startsWith("--target="));
    const cargoArgs = ["build", "--release", "-p", "baka-mpv-worker"];
    let targetSubdir = "";
    if (targetTripleArg) {
        const triple = targetTripleArg.slice("--target=".length);
        cargoArgs.push("--target", triple);
        targetSubdir = triple;
    }

    console.log(`[prepare-release] Building release baka-mpv-worker (${plat})...`);
    execFileSync("cargo", cargoArgs, {
        cwd: rootDir,
        stdio: "inherit",
    });

    fs.rmSync(resourcesDir, { recursive: true, force: true });
    fs.mkdirSync(resourcesDir, { recursive: true });
    fs.writeFileSync(
        path.join(resourcesDir, ".gitkeep"),
        "# Populated at release build time by scripts/prepare-release-resources.mjs\n",
    );

    const isWin = plat.startsWith("win32-");
    const workerBin = isWin ? "baka-mpv-worker.exe" : "baka-mpv-worker";
    const workerSrc = targetSubdir
        ? path.join(rootDir, "target", targetSubdir, "release", workerBin)
        : path.join(rootDir, "target", "release", workerBin);
    if (!fs.existsSync(workerSrc)) {
        throw new Error(`Missing built worker binary at ${workerSrc}`);
    }
    const workerDst = path.join(resourcesDir, workerBin);
    fs.copyFileSync(workerSrc, workerDst);
    if (!isWin) {
        fs.chmodSync(workerDst, 0o755);
    }

    const manifestSrc = path.join(rootDir, "res", "mpv-runtime-manifest.json");
    if (fs.existsSync(manifestSrc)) {
        fs.copyFileSync(manifestSrc, path.join(resourcesDir, "mpv-runtime-manifest.json"));
    }

    const mpvRuntimeSrc = await ensureMpvRuntime(plat);
    if (mpvRuntimeSrc) {
        const mpvRuntimeDst = path.join(resourcesDir, "mpv", plat);
        fs.cpSync(mpvRuntimeSrc, mpvRuntimeDst, { recursive: true });
        console.log(`[prepare-release] Staged mpv runtime from ${mpvRuntimeSrc}`);
    }

    console.log(`[prepare-release] Staged release resources in ${resourcesDir}`);
}

main().catch((err) => {
    console.error("[prepare-release] Failed:", err);
    process.exit(1);
});
