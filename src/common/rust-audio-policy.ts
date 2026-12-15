/** Select by actual codec, independently of source names and quality labels. */
export function requiresRustAudio(source: { url?: string; audioInfo?: { codec?: string; channels?: number } }): boolean {
    const codec = typeof source.audioInfo?.codec === "string" ? source.audioInfo.codec.toLowerCase().replace(/[-_\s.']/g, "") : "";
    if (source.audioInfo?.channels === 16 && (codec === "vorbis" || codec === "oggvorbis")) return true;
    if (["eac3", "ec3", "ac4", "av3a", "ape", "monkeysaudio", "wavpack", "wv"].includes(codec)) return true;
    try {
        return /\.(?:eac3|ec3|ac4|av3a|ape|wv)$/i.test(new URL(source.url ?? "").pathname);
    } catch {
        return false;
    }
}
