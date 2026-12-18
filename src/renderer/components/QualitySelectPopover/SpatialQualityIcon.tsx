interface SpatialQualityIconProps {
    quality: IMusic.IQualityKey;
    className?: string;
}

export default function SpatialQualityIcon({ quality, className }: SpatialQualityIconProps) {
    return (
        <svg
            className={className}
            viewBox="0 0 24 24"
            fill="currentColor"
            aria-hidden="true"
        >
            {quality === "dolby" ? (
                <path d="M1 5h2.5a7 7 0 0 1 0 14H1zM23 5h-2.5a7 7 0 0 0 0 14H23z" />
            ) : (
                <>
                    <circle cx="12" cy="8" r="4" />
                    <path d="M5.5 19a6.5 5 0 0 1 13 0c-3.8 1.6-9.2 1.6-13 0Z" />
                    <path
                        d="M5 9.5C-1 11.5 0 16 12 16s13-4.5 7-6.5"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                    />
                </>
            )}
        </svg>
    );
}
