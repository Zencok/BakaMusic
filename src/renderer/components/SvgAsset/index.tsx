import { CSSProperties, SVGProps, memo } from "react";
import svgIcons from "virtual:svg-icons";

export type SvgAssetIconNames =
    | "audio-output"
    | "computer"
    | "album"
    | "app-mark"
    | "array-download-tray"
    | "arrows-pointing-in"
    | "arrows-pointing-out"
    | "arrow-left-end-on-rectangle"
    | "arrow-path"
    | "arrow-uturn-left"
    | "cd"
    | "chat-bubble-left-ellipsis"
    | "check"
    | "check-circle"
    | "chevron-double-down"
    | "chevron-double-up"
    | "chevron-down"
    | "chevron-left"
    | "chevron-right"
    | "clock"
    | "code-bracket-square"
    | "cog-8-tooth"
    | "dashboard-speed"
    | "document-plus"
    | "ellipsis-horizontal"
    | "fire"
    | "folder-open"
    | "font-size-larger"
    | "font-size-smaller"
    | "grip-vertical"
    | "hand-thumb-up"
    | "headphone"
    | "heart-outline"
    | "heart"
    | "identification"
    | "keyboard"
    | "language"
    | "link"
    | "list-bullet"
    | "lock-closed"
    | "lock-open"
    | "logo"
    | "map-aiming"
    | "lyric"
    | "lyric-en"
    | "magnifying-glass"
    | "mq"
    | "minus"
    | "motion-play"
    | "mv-speed"
    | "musical-note"
    | "pause"
    | "pencil-square"
    | "picture-in-picture-line"
    | "pitch-shift"
    | "play"
    | "playlist"
    | "plus"
    | "question-mark-circle"
    | "repeat-song-1"
    | "repeat-song"
    | "rolling-1s"
    | "share"
    | "shuffle"
    | "song-recognition"
    | "skip-left"
    | "skip-right"
    | "sort-asc"
    | "sort-desc"
    | "sparkles"
    | "speaker-wave"
    | "speaker-x-mark"
    | "square"
    | "trash"
    | "trophy"
    | "t-shirt-line"
    | "user"
    | "lq"
    | "hq"
    | "sq"
    | "x-mark";

interface IProps {
    iconName: SvgAssetIconNames;
    size?: number;
    title?: string;
    color?: string;
    style?: CSSProperties;
}
/**
 *
 * @param props
 * @returns
 */
function escapeTitle(value: string) {
    return value
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;");
}

function SvgAsset(props: IProps) {
    const entry = svgIcons[props.iconName];
    if (!entry) {
        return null;
    }
    const innerHtml = props.title
        ? `<title>${escapeTitle(props.title)}</title>${entry.inner}`
        : entry.inner;

    return (
        <svg
            {...(entry.attrs as SVGProps<SVGSVGElement>)}
            style={{
                width: props.size,
                height: props.size,
                color: props.color,
                display: "block",
                margin: 0,
                padding: 0,
                flexShrink: 0,
                transform: "none",
                ...props.style,
            }}
            dangerouslySetInnerHTML={{ __html: innerHtml }}
        ></svg>
    );
}

export default memo(SvgAsset, (prev, curr) => prev.iconName === curr.iconName);
