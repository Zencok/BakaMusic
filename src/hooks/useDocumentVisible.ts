import { useSyncExternalStore } from "react";

const listeners = new Set<() => void>();
const getSnapshot = () => document.visibilityState !== "hidden";
const getServerSnapshot = () => true;
const notify = () => listeners.forEach((listener) => listener());

function subscribe(listener: () => void) {
    if (listeners.size === 0) {
        document.addEventListener("visibilitychange", notify);
    }
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
        if (listeners.size === 0) {
            document.removeEventListener("visibilitychange", notify);
        }
    };
}

/** Share one lifecycle listener across progress consumers in this window. */
export default function useDocumentVisible() {
    return useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot);
}
