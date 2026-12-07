import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const pkg = JSON.parse(fs.readFileSync(path.join(rootDir, "package.json"), "utf8"));
const version = pkg.version || "2.0.0";

function main() {
    const skipAppBuild = process.argv.includes("--skip-app-build");

    if (!skipAppBuild) {
        console.log("[modern-installer] 1/4 Building web bundle & staging runtime resources...");
        execFileSync("node", ["scripts/prepare-release-resources.mjs"], {
            cwd: rootDir,
            stdio: "inherit",
        });
        execFileSync("npm", ["run", "build:web"], {
            cwd: rootDir,
            stdio: "inherit",
            shell: true,
        });
        console.log("[modern-installer] 2/4 Building release baka-music-desktop...");
        execFileSync("cargo", ["build", "--release", "-p", "baka-music-desktop"], {
            cwd: rootDir,
            stdio: "inherit",
        });
    }

    console.log("[modern-installer] 3/4 Building release baka-installer stub...");
    execFileSync("cargo", ["build", "--release", "-p", "baka-installer"], {
        cwd: rootDir,
        stdio: "inherit",
    });

    const stageDir = path.join(rootDir, "target", "release", "bundle", "modern-stage");
    fs.rmSync(stageDir, { recursive: true, force: true });
    fs.mkdirSync(path.join(stageDir, "resources"), { recursive: true });

    const appExe = path.join(rootDir, "target", "release", "baka-music-desktop.exe");
    if (!fs.existsSync(appExe)) {
        throw new Error(`Missing release binary: ${appExe}`);
    }
    fs.copyFileSync(appExe, path.join(stageDir, "baka-music-desktop.exe"));

    const resSrc = path.join(rootDir, "src-tauri", "resources");
    if (fs.existsSync(resSrc)) {
        fs.cpSync(resSrc, path.join(stageDir, "resources"), {
            recursive: true,
            filter: (src) => path.basename(src) !== ".gitkeep",
        });
    }

    const installerStub = path.join(rootDir, "target", "release", "baka-installer.exe");
    const outExe = path.join(
        rootDir,
        "target",
        "release",
        "bundle",
        "modern",
        `BakaMusic_${version}_x64-Setup.exe`,
    );

    console.log("[modern-installer] 4/4 Packing zstd self-extracting installer...");
    execFileSync(installerStub, ["--pack", stageDir, outExe, "15"], {
        cwd: rootDir,
        stdio: "inherit",
    });

    fs.rmSync(stageDir, { recursive: true, force: true });
    console.log(`[modern-installer] Done: ${outExe}`);
}

main();
