import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import MiniApp from "./MiniApp";
import "./index.scss";

const rootEl = document.getElementById("root");
if (rootEl) {
    createRoot(rootEl).render(
        <StrictMode>
            <MiniApp />
        </StrictMode>,
    );
}
