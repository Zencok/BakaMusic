import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import LyricsApp from "./LyricsApp";
import "./index.scss";

const rootEl = document.getElementById("root");
if (rootEl) {
    createRoot(rootEl).render(
        <StrictMode>
            <LyricsApp />
        </StrictMode>,
    );
}
