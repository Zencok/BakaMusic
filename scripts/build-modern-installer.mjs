import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { bumpBuildVersion } from "./build-version.mjs";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function verifyReleaseAssets(appExe) {
    const temporaryRoot = fs.realpathSync(tmpdir());
    const reportDirectory = fs.mkdtempSync(path.join(temporaryRoot, "baka-release-assets-"));
    try {
        const reportPath = path.join(reportDirectory, "report.json");
        execFileSync(appExe, ["--verify-release-assets", reportPath], {
            cwd: rootDir,
            stdio: "inherit",
            timeout: 15_000,
            windowsHide: true,
        });
        const report = JSON.parse(fs.readFileSync(reportPath, "utf8"));
        const requiredAssets = ["index.html", "lyrics.html", "minimode.html"];
        if (report.production !== true || !Array.isArray(report.assets)
            || !requiredAssets.every((asset) => report.assets.includes(asset))) {
            throw new Error("Release binary must embed production assets for all three windows");
        }
    } finally {
        const resolvedDirectory = path.resolve(reportDirectory);
        if (path.dirname(resolvedDirectory) !== temporaryRoot
            || !path.basename(resolvedDirectory).startsWith("baka-release-assets-")
            || fs.lstatSync(resolvedDirectory).isSymbolicLink()
            || fs.realpathSync(resolvedDirectory) !== resolvedDirectory) {
            throw new Error("Refusing to remove an unexpected release verification directory");
        }
        fs.rmSync(resolvedDirectory, { recursive: true, force: true });
    }
}

function removeStageDirectory(stageDir) {
    const expected = path.resolve(rootDir, "target", "release", "bundle", "modern-stage");
    if (path.resolve(stageDir) !== expected) {
        throw new Error("Refusing to remove an unexpected installer stage directory");
    }
    let current = rootDir;
    for (const component of ["target", "release", "bundle", "modern-stage"]) {
        current = path.join(current, component);
        let stat;
        try {
            stat = fs.lstatSync(current);
        } catch (error) {
            if (error.code === "ENOENT") {
                return;
            }
            throw error;
        }
        if (stat.isSymbolicLink() || !stat.isDirectory()) {
            throw new Error(`Refusing to remove an installer stage through a non-directory or link: ${current}`);
        }
    }
    fs.rmSync(expected, { recursive: true, force: true });
}

function main() {
    const skipAppBuild = process.argv.includes("--skip-app-build");
    const version = skipAppBuild
        ? JSON.parse(fs.readFileSync(path.join(rootDir, "package.json"), "utf8")).version
        : bumpBuildVersion(rootDir);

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
        execFileSync("cargo", ["build", "--release", "-p", "baka-music-desktop", "--features", "custom-protocol"], {
            cwd: rootDir,
            stdio: "inherit",
        });
    }

    console.log("[modern-installer] 3/4 Building release baka-installer stub...");
    execFileSync("cargo", ["build", "--release", "-p", "baka-installer"], {
        cwd: rootDir,
        stdio: "inherit",
    });

    const appExe = path.join(rootDir, "target", "release", "baka-music-desktop.exe");
    if (!fs.existsSync(appExe)) {
        throw new Error(`Missing release binary: ${appExe}`);
    }
    verifyReleaseAssets(appExe);

    const stageDir = path.join(rootDir, "target", "release", "bundle", "modern-stage");
    removeStageDirectory(stageDir);
    fs.mkdirSync(path.join(stageDir, "resources"), { recursive: true });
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

    removeStageDirectory(stageDir);
    console.log(`[modern-installer] Done: ${outExe}`);
}

main();
