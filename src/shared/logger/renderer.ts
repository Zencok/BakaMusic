function logInfo(...args: unknown[]) {
    // eslint-disable-next-line no-console
    console.info("[BakaMusic]", ...args);
}

function logWarn(...args: unknown[]) {
    // eslint-disable-next-line no-console
    console.warn("[BakaMusic]", ...args);
}

function logError(...args: unknown[]) {
    // eslint-disable-next-line no-console
    console.error("[BakaMusic]", ...args);
}

function logPerf(...args: unknown[]) {
    // eslint-disable-next-line no-console
    console.debug("[BakaMusic:perf]", ...args);
}

export default {
    logInfo,
    logWarn,
    logError,
    logPerf,
};
