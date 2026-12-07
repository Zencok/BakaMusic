import fs from "node:fs";
import path from "node:path";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import svgr from "vite-plugin-svgr";

const SVG_ATTR_MAP: Record<string, string> = {
    "class": "className",
    "clip-path": "clipPath",
    "clip-rule": "clipRule",
    "color-interpolation-filters": "colorInterpolationFilters",
    "fill-opacity": "fillOpacity",
    "fill-rule": "fillRule",
    "stroke-dasharray": "strokeDasharray",
    "stroke-dashoffset": "strokeDashoffset",
    "stroke-linecap": "strokeLinecap",
    "stroke-linejoin": "strokeLinejoin",
    "stroke-miterlimit": "strokeMiterlimit",
    "stroke-opacity": "strokeOpacity",
    "stroke-width": "strokeWidth",
    "xml:space": "xmlSpace",
};

function parseSvgFile(raw: string): { attrs: Record<string, string>; inner: string } {
    const match = raw.match(/<svg\b([^>]*)>([\s\S]*?)<\/svg>/i);
    if (!match) {
        return { attrs: { viewBox: "0 0 24 24" }, inner: "" };
    }
    const rawAttrs = match[1] ?? "";
    const inner = (match[2] ?? "").trim();
    const attrs: Record<string, string> = {};
    const attrPattern = /([a-zA-Z_:][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
    let attrMatch: RegExpExecArray | null;
    while ((attrMatch = attrPattern.exec(rawAttrs)) !== null) {
        const key = attrMatch[1];
        const value = attrMatch[2] ?? attrMatch[3] ?? "";
        if (key === "xmlns" || key.startsWith("xmlns:") || key === "width" || key === "height") {
            continue;
        }
        const reactKey = SVG_ATTR_MAP[key] ?? key;
        attrs[reactKey] = value;
    }
    return { attrs, inner };
}

function bakaSvgIconsPlugin(): Plugin {
    const virtualId = "virtual:svg-icons";
    const resolvedId = `\0${virtualId}`;
    const iconsDir = path.resolve(__dirname, "src/assets/icons");

    return {
        name: "baka-svg-icons",
        resolveId(id) {
            if (id === virtualId) return resolvedId;
            return null;
        },
        load(id) {
            if (id !== resolvedId) return null;
            const entries: Record<string, { attrs: Record<string, string>; inner: string }> = {};
            for (const file of fs.readdirSync(iconsDir)) {
                if (!file.endsWith(".svg")) continue;
                const name = file.slice(0, -4);
                const raw = fs.readFileSync(path.join(iconsDir, file), "utf8");
                entries[name] = parseSvgFile(raw);
            }
            return `export default ${JSON.stringify(entries)};`;
        },
    };
}

export default defineConfig({
    plugins: [
        bakaSvgIconsPlugin(),
        react(),
        svgr({
            svgrOptions: {
                prettier: false,
                svgo: false,
                titleProp: true,
                ref: true,
            },
        }),
    ],
    clearScreen: false,
    optimizeDeps: {
        include: [
            "react",
            "react-dom",
            "react-dom/client",
            "react/jsx-runtime",
            "react-router-dom",
            "react-error-boundary",
            "react-i18next",
            "i18next",
            "react-toastify",
            "rc-slider",
            "dexie",
            "dayjs",
            "eventemitter3",
            "hotkeys-js",
            "immer",
            "p-queue",
            "classnames",
            "@headlessui/react",
            "@tanstack/react-table",
            "lodash.debounce",
            "lodash.shuffle",
            "lodash.throttle",
            "lodash.clonedeep",
            "@tauri-apps/api/core",
            "@tauri-apps/api/event",
            "@tauri-apps/api/window",
        ],
    },
    server: {
        port: 1420,
        strictPort: true,
        watch: {
            ignored: ["**/src-tauri/**", "**/rust/**", "**/target/**"],
        },
    },
    resolve: {
        alias: {
            "@": path.resolve(__dirname, "src"),
            "@host": path.resolve(__dirname, "src/host-api"),
            "@shared": path.resolve(__dirname, "src/shared"),
            "@renderer": path.resolve(__dirname, "src/renderer"),
            "@renderer-lrc": path.resolve(__dirname, "src/renderer-lrc"),
            "@renderer-minimode": path.resolve(__dirname, "src/renderer-minimode"),
            "@amll": path.resolve(__dirname, "src/amll-core"),
            "@amll-core": path.resolve(__dirname, "src/amll-core"),
            "#interfaces": path.resolve(__dirname, "src/amll-core/interfaces.ts"),
            "#utils": path.resolve(__dirname, "src/amll-core/utils"),
            "#styles": path.resolve(__dirname, "src/amll-core/styles"),
            "#lyric": path.resolve(__dirname, "src/amll-core/lyric-player"),
            "#bg": path.resolve(__dirname, "src/amll-core/bg-render"),
        },
    },
    build: {
        outDir: "dist",
        emptyOutDir: true,
        target: ["es2022", "chrome105", "safari15"],
        rollupOptions: {
            input: {
                main: path.resolve(__dirname, "index.html"),
                lyrics: path.resolve(__dirname, "lyrics.html"),
                minimode: path.resolve(__dirname, "minimode.html"),
            },
        },
    },
});
