import { CSSProperties, ComponentType, SVGProps, memo } from "react";

const iconModules = import.meta.glob<{ default: ComponentType<SVGProps<SVGSVGElement> & { title?: string }> }>(
    "@/assets/icons/*.svg",
    { query: "?react", eager: true },
);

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
function SvgAsset(props: IProps) {
    const mod = iconModules[`/src/assets/icons/${props.iconName}.svg`];
    const SvgComponent = mod?.default;
    if (!SvgComponent) {
        return null;
    }

    return (
        <SvgComponent
            title={props.title}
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
        ></SvgComponent>
    );
}

export default memo(SvgAsset, (prev, curr) => prev.iconName === curr.iconName);
