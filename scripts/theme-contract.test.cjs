/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires, no-console -- Standalone CommonJS test runner. */
const assert = require("node:assert/strict");
require("./register-test-aliases.cjs");
const {
    THEME_SPEC_V2,
    parseThemeCss,
    validateThemePackConfig,
} = require("../src/shared/themepack/contract");
const { BUILTIN_DEFAULT_THEME_CSS } = require("../src/shared/themepack/default-theme");
const { matchesThemeSearch } = require("../src/renderer/pages/main-page/views/theme-view/theme-search");
const {
    buildMusicBarPalette,
    compositeRgb,
    getContrastRatio,
    MUSIC_BAR_GLASS_TINT_ALPHA,
} = require("../src/renderer/components/MusicBar/palette");

function createSolidImageData(red, green, blue, count = 64) {
    const data = new Uint8ClampedArray(count * 4);
    for (let index = 0; index < count; index += 1) {
        data.set([red, green, blue, 255], index * 4);
    }
    return data;
}

function parseRgbColor(value) {
    const match = value.match(/^rgb\((\d+), (\d+), (\d+)\)$/);
    assert.ok(match, `Expected RGB color, received: ${value}`);
    return {
        r: Number(match[1]),
        g: Number(match[2]),
        b: Number(match[3]),
    };
}

assert.equal(matchesThemeSearch({}, ""), true);
assert.equal(matchesThemeSearch({
    name: "Midnight Blue",
    author: "Baka Team",
}, "midnight baka"), true);
assert.equal(matchesThemeSearch({
    description: "柔和的浅色主题",
}, "浅色"), true);
assert.equal(matchesThemeSearch({ name: "Aurora" }, "store-slug", ["store-slug"]), true);
assert.equal(matchesThemeSearch({ name: "Aurora" }, "missing"), false);

const builtin = parseThemeCss(BUILTIN_DEFAULT_THEME_CSS);
assert.equal(builtin.tokens.get("--theme-scheme"), "light");
assert.equal(builtin.darkTokens?.get("--theme-scheme"), "dark");

// Adaptive theme shape: base light block plus a dark prefers-color-scheme block.
const adaptiveSample = parseThemeCss(`
    :root {
        --theme-primary: #5ee2d4;
        --theme-bg: #f5f7fa;
        --theme-text: #111;
        --theme-scheme: light;
    }
    @media (prefers-color-scheme: dark) {
        :root {
            --theme-primary: #5ee2d4;
            --theme-bg: #111318;
            --theme-text: #e8eaed;
            --theme-scheme: dark;
        }
    }
`);
assert.equal(adaptiveSample.tokens.get("--theme-scheme"), "light");
assert.equal(adaptiveSample.darkTokens?.get("--theme-scheme"), "dark");
assert.equal(adaptiveSample.darkTokens?.get("--theme-bg"), "#111318");
assert.match(
    adaptiveSample.css,
    /@media \(prefers-color-scheme: dark\)\s*\{\s*html\[data-theme-spec="2"\]/,
);
const adaptiveCssBaseBlock = adaptiveSample.css.slice(
    0,
    adaptiveSample.css.indexOf("@media"),
);
assert.doesNotMatch(
    adaptiveCssBaseBlock,
    /--theme-bg:\s*#111318/,
    "dark values must stay inside the dark media block",
);
// Error combos: wrong scheme polarity in either block must be rejected.
assert.throws(() => parseThemeCss(`
    :root {
        --theme-primary: red;
        --theme-bg: #fff;
        --theme-text: #000;
        --theme-scheme: dark;
    }
    @media (prefers-color-scheme: dark) {
        :root {
            --theme-primary: red;
            --theme-bg: #111;
            --theme-text: #eee;
            --theme-scheme: dark;
        }
    }
`), "adaptive base block must be light");
assert.throws(() => parseThemeCss(`
    :root {
        --theme-primary: red;
        --theme-bg: #fff;
        --theme-text: #000;
        --theme-scheme: light;
    }
    @media (prefers-color-scheme: dark) {
        :root {
            --theme-primary: red;
            --theme-bg: #111;
            --theme-text: #eee;
            --theme-scheme: light;
        }
    }
`), "adaptive dark block must be dark");
assert.throws(() => parseThemeCss(`
    :root {
        --theme-primary: red;
        --theme-bg: #fff;
        --theme-text: #000;
        --theme-scheme: light;
    }
    @media (prefers-color-scheme: dark) {
        :root {
            --theme-primary: red;
            --theme-bg: #111;
            --theme-text: #eee;
        }
    }
`), "adaptive dark block must redeclare the scheme token");

const stableBluePalettes = buildMusicBarPalette(createSolidImageData(45, 105, 165), 8, 8);
const paletteBackdrops = {
    light: { r: 247, g: 249, b: 252 },
    dark: { r: 13, g: 16, b: 23 },
};
for (const palettes of [
    stableBluePalettes,
    buildMusicBarPalette(createSolidImageData(225, 215, 185), 8, 8),
]) {
    assert.ok(palettes);
    for (const tone of ["light", "dark"]) {
        const palette = palettes[tone];
        const surface = parseRgbColor(palette["--musicBarSurface"]);
        const surfaceAlt = parseRgbColor(palette["--musicBarSurfaceAlt"]);
        const accent = parseRgbColor(palette["--musicBarAccent"]);
        const text = parseRgbColor(palette["--musicBarText"]);
        const primaryText = parseRgbColor(palette["--musicBarPrimaryText"]);
        const effectiveSurfaces = [surface, surfaceAlt].map((color) => compositeRgb(
            color,
            paletteBackdrops[tone],
            MUSIC_BAR_GLASS_TINT_ALPHA,
        ));

        for (const effectiveSurface of effectiveSurfaces) {
            assert.ok(getContrastRatio(text, effectiveSurface) >= 4.5);
            assert.ok(getContrastRatio(accent, effectiveSurface) >= 3);
        }
        assert.ok(getContrastRatio(primaryText, accent) >= 4.5);
    }
}

const transparentPixels = createSolidImageData(20, 20, 20, 16);
for (let index = 3; index < transparentPixels.length; index += 4) {
    transparentPixels[index] = 0;
}
assert.equal(buildMusicBarPalette(transparentPixels, 4, 4), null);

const valid = parseThemeCss(`
    /* comments are discarded */
    :root {
        --theme-primary: #5ee2d4;
        --theme-bg: rgba(94, 226, 212, 0.12);
        --theme-text: #111;
        --theme-scheme: light;
        --theme-header-bg: var(--theme-bg);
        --theme-bg-image: url("@/imgs/bg.jpg");
    }
`);
assert.equal(valid.tokens.get("--theme-header-bg"), "var(--theme-bg)");
assert.match(valid.css, /^html\[data-theme-spec="2"\]/);

// Installed themes may still use compatibility tokens.
assert.doesNotThrow(() => parseThemeCss(`
    :root {
        --theme-primary: #5ee2d4;
        --theme-bg: #111;
        --theme-text: #fff;
        --theme-scheme: dark;
        --theme-detail-surface: red;
        --theme-detail-accent: lime;
    }
`));

const invalidSamples = [
    ":root { --theme-primary: red; } .header-container { display: none; }",
    ":root { --theme-primary: red !important; --theme-bg: #fff; --theme-text: #000; --theme-scheme: light; }",
    ":root { --theme-primary: red; --theme-bg: #fff; --theme-text: #000; --theme-scheme: light; --appSurface: red; }",
    ":root { --theme-primary: red; --theme-bg: #fff; --theme-text: #000; --theme-scheme: light; --theme-card-bg: var(--appSurface); }",
    ":root { --theme-primary: red; --theme-bg: #fff; --theme-text: #000; --theme-scheme: auto; }",
    ":root { --theme-primary: red; --theme-bg: #fff; --theme-text: #000; --theme-scheme: light; --theme-surface-alpha: 1.2; }",
];
for (const sample of invalidSamples) {
    assert.throws(() => parseThemeCss(sample));
}

const config = {
    spec: THEME_SPEC_V2,
    id: "theme-id",
    createdAt: "2026-07-14T05:46:43.102Z",
    name: "Example Theme",
    author: "Baka",
    version: "2.1.0",
    preview: "@/imgs/preview.jpg",
    description: "Theme config fixture",
    tags: ["minimal"],
};
for (const scheme of ["light", "dark", "system"]) {
    assert.doesNotThrow(() => validateThemePackConfig({ ...config, scheme }));
}
assert.throws(() => validateThemePackConfig({ ...config, scheme: "auto" }));
assert.throws(() => validateThemePackConfig({ ...config, scheme: "light", unexpected: true }));

console.log("theme-contract: all assertions passed");
