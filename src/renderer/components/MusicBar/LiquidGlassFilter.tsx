import { RefObject } from "react";

export function useMusicBarLiquidGlass(
    _targetRef: RefObject<HTMLDivElement | null>,
) {
    // Use hardware-composited CSS backdrop-filter instead of an SVG feDisplacementMap
    // graph over dynamic progress controls, avoiding WebView2 readback stalls.
    return { mapHref: "", supported: false };
}

export default function LiquidGlassFilter(_props: { mapHref: string }) {
    return null;
}
