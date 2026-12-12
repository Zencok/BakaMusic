import OpenCC from "opencc-js/t2cn";
import BoundedLruCache, { estimateStringBytes } from "./cache/bounded-lru-cache";

export type SearchableValue = string | number | null | undefined;

export interface ISearchMatchOptions {
    caseSensitive?: boolean;
}

const traditionalToSimplified = OpenCC.Converter({ from: "t", to: "cn" });
const combiningMarksPattern = /\p{M}+/gu;
const compactSeparatorsPattern = /[\p{P}\p{S}\s]+/gu;

export function normalizeSearchValue(
    value: SearchableValue,
    options: ISearchMatchOptions = {},
) {
    if (value === null || value === undefined) {
        return "";
    }
    const compatibleText = String(value).normalize("NFKC");
    const simplifiedText = traditionalToSimplified(compatibleText)
        .normalize("NFKD")
        .replace(combiningMarksPattern, "");
    return (options.caseSensitive ? simplifiedText : simplifiedText.toLocaleLowerCase())
        .trim()
        .replace(/\s+/gu, " ");
}

function compactSearchValue(value: string) {
    return value.replace(compactSeparatorsPattern, "");
}

// One-off callers share bounded caches; list searches retain their own weak index.
const MAX_CACHED_VALUES = 100_000;
const MAX_CACHE_BYTES = 8 * 1024 * 1024;
const normalizedValueCache = new BoundedLruCache<string>(MAX_CACHED_VALUES, MAX_CACHE_BYTES);
const compactValueCache = new BoundedLruCache<string>(MAX_CACHED_VALUES, MAX_CACHE_BYTES);

function cachedNormalizeValue(value: SearchableValue, options: ISearchMatchOptions) {
    if (value === null || value === undefined || value === "") {
        return "";
    }
    const cacheKey = `${options.caseSensitive ? 1 : 0} ${value}`;
    const cached = normalizedValueCache.get(cacheKey);
    if (cached !== undefined) {
        return cached;
    }
    const normalized = normalizeSearchValue(value, options);
    normalizedValueCache.set(
        cacheKey,
        normalized,
        estimateStringBytes(cacheKey) + estimateStringBytes(normalized),
    );
    return normalized;
}

function cachedCompactValue(value: string) {
    const cached = compactValueCache.get(value);
    if (cached !== undefined) {
        return cached;
    }
    const compact = compactSearchValue(value);
    compactValueCache.set(value, compact, estimateStringBytes(value) + estimateStringBytes(compact));
    return compact;
}

interface IPreparedSearchValues {
    searchableText: string;
    compactValues: string[];
}

function prepareSearchValues(
    values: ReadonlyArray<SearchableValue>,
    options: ISearchMatchOptions,
    cached = false,
): IPreparedSearchValues {
    const normalizedValues = values.map((value) => cached
        ? cachedNormalizeValue(value, options)
        : normalizeSearchValue(value, options)).filter(Boolean);
    return {
        searchableText: normalizedValues.join("\n"),
        compactValues: normalizedValues.map(cached ? cachedCompactValue : compactSearchValue),
    };
}

function createPreparedMatcher(query: string, options: ISearchMatchOptions) {
    const normalizedQuery = normalizeSearchValue(query, options);
    const compactQuery = compactSearchValue(normalizedQuery);
    const tokens = normalizedQuery.split(/\s+/u).filter(Boolean).map((text) => ({
        text,
        compact: compactSearchValue(text),
    }));
    return ({ searchableText, compactValues }: IPreparedSearchValues) => {
        if (!normalizedQuery || searchableText.includes(normalizedQuery)) {
            return true;
        }
        if (compactQuery.length >= 2 && compactValues.some((value) => value.includes(compactQuery))) {
            return true;
        }
        return tokens.length > 1 && tokens.every((token) => {
            return searchableText.includes(token.text)
                || (token.compact.length >= 2
                    && compactValues.some((value) => value.includes(token.compact)));
        });
    };
}

export function createSearchMatcher(query: string, options: ISearchMatchOptions = {}) {
    const matches = createPreparedMatcher(query, options);
    return (values: ReadonlyArray<SearchableValue>) => !query.trim()
        || matches(prepareSearchValues(values, options, true));
}

/** Cache prepared fields by object identity without retaining removed list items. */
export function createListSearch<T extends object>(
    getValues: (item: T) => ReadonlyArray<SearchableValue>,
) {
    const entries = new WeakMap<T, {
        values: ReadonlyArray<SearchableValue>;
        caseSensitive: boolean;
        prepared: IPreparedSearchValues;
    }>();
    return (items: T[], query: string, options: ISearchMatchOptions = {}) => {
        if (!query.trim()) {
            return items;
        }
        const caseSensitive = options.caseSensitive === true;
        const matches = createPreparedMatcher(query, { caseSensitive });
        return items.filter((item) => {
            const values = getValues(item);
            let entry = entries.get(item);
            if (
                !entry || entry.caseSensitive !== caseSensitive
                || entry.values.length !== values.length
                || entry.values.some((value, index) => value !== values[index])
            ) {
                entry = {
                    values: [...values],
                    caseSensitive,
                    prepared: prepareSearchValues(values, { caseSensitive }),
                };
                entries.set(item, entry);
            }
            return matches(entry.prepared);
        });
    };
}

export function matchesSearchValues(
    values: ReadonlyArray<SearchableValue>,
    query: string,
    options: ISearchMatchOptions = {},
) {
    return createSearchMatcher(query, options)(values);
}
