import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
    plugins: [react()],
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
            "@amll": path.resolve(__dirname, "src/amll-core"),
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
