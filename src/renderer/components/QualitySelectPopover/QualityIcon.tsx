import { ClassicLosslessIcon } from "../MusicDetail/widgets/ClassicAmlLDetail/icons";
import SpatialQualityIcon from "./SpatialQualityIcon";

interface QualityIconProps {
    quality: IMusic.IQualityKey;
    className?: string;
}

const lowWave = "M2 14C3.5 10.5 5 9 7 9s3.5 1.5 5 3 3 3 5 3 3.5-1.5 5-5";
const paths = {
    "96k": lowWave,
    "128k": lowWave,
    "192k": "M2 12C3.7 7 4.8 5 7 5s3.3 2 5 7 2.8 7 5 7 3.3-2 5-7",
    "320k": "M2 12C3.6 5 5.4 5 7 12S10.4 19 12 12 15.4 5 17 12 20.4 19 22 12",
    vinyl: "M15 3a9.5 9.5 0 1 0 6 11M6 12a6 6 0 0 1 6-6m2 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0M21 3v6l-4 6",
    master: "M2 10v4M6 18V7c0-2.5 2.8-2.9 3.6-.5L12 14l2.4-7.5C15.2 4.1 18 4.5 18 7v11M22 10v4",
};

const doubleWave = "M1 7C4-1 7-1 10 6S16 13 19 6 25-1 29 6";
const denseWave = "M1 10C3 0 5 0 7 10S11 20 13 10 17 0 19 10 23 20 25 10";

export default function QualityIcon({ quality, className }: QualityIconProps) {
    if (quality === "dolby" || quality === "atmos" || quality === "atmos_plus" || quality === "atmos_pro") {
        return <SpatialQualityIcon quality={quality} className={className} />;
    }

    if (quality === "flac") {
        return <ClassicLosslessIcon className={className} />;
    }
    if (quality === "flac24bit" || quality === "hires") {
        return (
            <svg
                className={className}
                viewBox="0 0 30 20"
                fill="none"
                aria-hidden="true"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
            >
                {quality === "flac24bit" ? (
                    <>
                        <path d={doubleWave} />
                        <path d={doubleWave} transform="translate(0 8)" />
                    </>
                ) : (
                    <>
                        <path d={denseWave} />
                        <path d={denseWave} transform="translate(4 0)" />
                    </>
                )}
            </svg>
        );
    }

    return (
        <svg className={className} viewBox="0 0 24 24" fill="none" aria-hidden="true">
            <path
                d={paths[quality]}
                stroke="currentColor"
                strokeWidth={quality === "vinyl" ? 2 : 2.4}
                strokeLinecap="round"
                strokeLinejoin="round"
            />
        </svg>
    );
}
