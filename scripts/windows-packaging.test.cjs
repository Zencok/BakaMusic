/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const projectRoot = path.join(__dirname, "..");
const {
    createNsisWebPackageUrl,
} = require(path.join(projectRoot, "config/forge-nsis-maker.ts"));
async function testInstallerCleanup() {
    if (process.platform !== "win32") {
        console.log("windows-packaging: native NSIS cleanup test requires Windows");
        return;
    }
    const { getMakeNsisPath } = require("app-builder-lib/out/toolsets/windows");
    const compiler = await getMakeNsisPath();
    const testRoot = fs.mkdtempSync(path.join(os.tmpdir(), "bakamusic-nsis-cleanup-"));
    const installer = path.join(testRoot, "cleanup.exe");
    function execute(file, args, env = process.env) {
        const result = spawnSync(file, args, {
            env,
            encoding: "utf8",
            windowsHide: true,
            timeout: 30_000,
        });
        assert.ifError(result.error);
        assert.equal(result.status, 0, `${file}: ${result.stdout}\n${result.stderr}`);
    }
    try {
        execute(compiler.path, [
            "/V2",
            `/DOUTPUT_FILE=${installer}`,
            `/DINSTALLER_INCLUDE=${path.join(projectRoot, "release/installer.nsh")}`,
            path.join(__dirname, "fixtures/windows-installer-cleanup.nsi"),
        ], { ...process.env, ...compiler.env });
        let shortNameCovered = false;
        for (const scenario of ["fresh", "inno-migration", "repair"]) {
            const installDir = path.join(testRoot, `${scenario} BakaMusic`);
            fs.mkdirSync(installDir);
            const legacyFiles = scenario === "inno-migration"
                ? ["000", "001", "009", "010", "099", "100", "999"].flatMap(
                    (suffix) => ["exe", "dat", "msg"].map((ext) => `unins${suffix}.${ext}`),
                ) : [];
            const retainedFiles = [
                "BakaMusic.exe", "uninsABC.exe", "unins000.exe.bak", "unins1000.exe",
                "uninstall-notes.dat", "uninstall-notes.msg", "preferences.json",
            ];
            for (const name of [...legacyFiles, ...retainedFiles]) {
                fs.writeFileSync(path.join(installDir, name), name);
            }
            const uninstaller = path.join(installDir, "Uninstall BakaMusic.exe");
            const installerEnv = { ...process.env, BAKAMUSIC_NSIS_TEST_DIR: installDir };
            if (scenario === "repair") {
                execute(installer, ["/S"], installerEnv);
                // Model a previous install with the uninstaller missing.
                fs.unlinkSync(uninstaller);
            }
            execute(installer, ["/S"], installerEnv);
            assert.ok(fs.existsSync(uninstaller), `${scenario}: uninstaller must survive cleanup`);
            for (const name of legacyFiles) {
                assert.equal(fs.existsSync(path.join(installDir, name)), false, name);
            }
            for (const name of retainedFiles) {
                assert.equal(fs.readFileSync(path.join(installDir, name), "utf8"), name);
            }
            shortNameCovered ||= fs.existsSync(path.join(installDir, "short-name-match.txt"));
            // _?= must be unquoted and last; NSIS consumes the rest of the command
            // line. Run in place so the process is waited for instead of a temp copy.
            const result = spawnSync(uninstaller, ["/S", `_?=${installDir}`], {
                windowsHide: true,
                windowsVerbatimArguments: true,
                timeout: 30_000,
            });
            assert.ifError(result.error);
            assert.equal(result.status, 0, `${scenario}: uninstaller must run successfully`);
            assert.ok(fs.existsSync(path.join(installDir, "uninstaller-ran.txt")), scenario);
        }
        console.log(`windows-packaging: NSIS cleanup passed (8.3 collision ${shortNameCovered ? "covered" : "unavailable on test volume"})`);
    } finally {
        const relative = path.relative(os.tmpdir(), testRoot);
        assert.ok(relative.startsWith("bakamusic-nsis-cleanup-") && !relative.includes(path.sep));
        fs.rmSync(testRoot, { recursive: true, force: true });
    }
}

async function run() {
    assert.equal(
        createNsisWebPackageUrl("https://example.com/releases/", "music", "1.2.3", "x64"),
        "https://example.com/releases/v1.2.3/music-1.2.3-x64.nsis.7z",
    );
    assert.equal(
        createNsisWebPackageUrl("https://example.com/releases", "music", "1.2.3+build", "arm64", "https://mirror.example/"),
        "https://mirror.example/https://example.com/releases/v1.2.3%2Bbuild/music-1.2.3%2Bbuild-arm64.nsis.7z",
    );
    await testInstallerCleanup();
    console.log("windows-packaging: all assertions passed");
}

run().catch((error) => {
    console.error(error);
    process.exitCode = 1;
});
