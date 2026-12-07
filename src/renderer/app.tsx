import AppHeader from "./components/Header";
import { CSSProperties, Suspense, lazy, useEffect, useState } from "react";

import "./app.scss";
import MusicBar from "./components/MusicBar";
import { Outlet } from "react-router-dom";
import { musicDetailShownStore } from "@renderer/components/MusicDetail/store";

const LazyMusicDetail = lazy(() => import("@renderer/components/MusicDetail"));

const APP_CONTAINER_STYLE: CSSProperties = {
    width: "100%",
    height: "100%",
    display: "flex",
    flexDirection: "column",
    overflow: "clip",
    position: "relative",
};

const BODY_CONTAINER_STYLE: CSSProperties = {
    width: "100%",
    flex: "1 1 0",
    minWidth: 0,
    minHeight: 0,
    display: "flex",
    position: "relative",
    isolation: "isolate",
    overflow: "hidden",
};

function DeferredMusicDetail() {
    const shown = musicDetailShownStore.useValue();
    const [mounted, setMounted] = useState(shown);

    useEffect(() => {
        if (shown && !mounted) {
            setMounted(true);
        }
    }, [shown, mounted]);

    useEffect(() => {
        if (mounted) return;
        const preload = () => {
            void import("@renderer/components/MusicDetail");
        };
        if (typeof requestIdleCallback === "function") {
            const id = requestIdleCallback(preload, { timeout: 2500 });
            return () => cancelIdleCallback(id);
        }
        const timer = window.setTimeout(preload, 1200);
        return () => window.clearTimeout(timer);
    }, [mounted]);

    if (!mounted) {
        return null;
    }
    return (
        <Suspense fallback={null}>
            <LazyMusicDetail></LazyMusicDetail>
        </Suspense>
    );
}

export default function App() {
    return (
        <div className="app-container" style={APP_CONTAINER_STYLE}>
            <AppHeader></AppHeader>
            <div className="body-container" style={BODY_CONTAINER_STYLE}>
                <Outlet></Outlet>
            </div>
            <DeferredMusicDetail></DeferredMusicDetail>
            <MusicBar></MusicBar>
        </div>
    );
}
