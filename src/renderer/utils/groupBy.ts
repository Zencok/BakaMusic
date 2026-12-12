/** Group in input order, retaining the original items without copying growing buckets. */
export default function groupBy<T>(
    values: readonly T[],
    keyFinder: keyof T | ((item: T) => PropertyKey | null | undefined),
): Record<PropertyKey, T[]> {
    const groups = Object.create(null) as Record<PropertyKey, T[]>;

    for (const item of values) {
        const value = typeof keyFinder === "function" ? keyFinder(item) : item[keyFinder];
        const key = typeof value === "symbol" ? value : String(value);
        (groups[key] ??= []).push(item);
    }

    return groups;
}
