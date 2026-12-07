import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import svgr from "vite-plugin-svgr";

export default defineConfig({
    plugins: [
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
