import { parse, type Node, type ObjectExpression, type MemberExpression } from "acorn";

export interface RetiredMetadata { platform?: string; name?: string; version?: string; author?: string }
const metadataKeys = ["platform", "name", "version", "author"] as const;
type MetadataKey = typeof metadataKeys[number];
function propertyName(node: Node) {
    if (node.type === "Identifier") return (node as Node & { name: string }).name;
    if (node.type === "Literal") return (node as Node & { value: unknown }).value;
    return undefined;
}
function isModuleExports(node: Node) {
    if (node.type !== "MemberExpression") return false;
    const member = node as MemberExpression;
    return !member.computed && member.object.type === "Identifier" && member.object.name === "module"
        && member.property.type === "Identifier" && member.property.name === "exports";
}
function isNode(value: unknown): value is Node {
    return !!value && typeof value === "object" && typeof (value as Node).type === "string" && typeof (value as Node).start === "number";
}
function walk(root: Node, check: (node: Node) => boolean) {
    const pending = [root];
    let count = 0;
    while (pending.length) {
        const node = pending.pop();
        if (!node) break;
        if (++count > 300_000 || !check(node)) return false;
        for (const value of Object.values(node)) {
            if (Array.isArray(value)) pending.push(...value.filter(isNode));
            else if (isNode(value)) pending.push(value);
        }
    }
    return true;
}
function objectMetadata(object: ObjectExpression) {
    const values: Partial<Record<MetadataKey, string>> = {};
    const seen = new Set<MetadataKey>();
    let ownershipSafe = true;
    for (const property of object.properties) {
        if (property.type === "SpreadElement" || property.computed) {
            ownershipSafe = false; continue;
        }
        const key = propertyName(property.key);
        if (key === "__proto__") ownershipSafe = false;
        if (!metadataKeys.includes(key as MetadataKey)) continue;
        const field = key as MetadataKey;
        if (seen.has(field)) {
            delete values[field]; ownershipSafe = false; continue;
        }
        seen.add(field);
        const value = property.value.type === "Literal" ? property.value.value : undefined;
        if (property.kind !== "init" || property.method || typeof value !== "string" || !value.trim()
            || value.length > (field === "platform" ? 128 : 512)
            || [...value].some((character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127)) continue;
        values[field] = value;
    }
    return { values, ownershipSafe };
}

/** Parse syntax only: no legacy module, getter, import, template or handler is evaluated. */
export function readRetiredMetadata(source: string): RetiredMetadata {
    try {
        const program = parse(source, { ecmaVersion: "latest", sourceType: "script", allowHashBang: true });
        const assignments = program.body.flatMap((statement) => statement.type === "ExpressionStatement"
            && statement.expression.type === "AssignmentExpression" && isModuleExports(statement.expression.left)
            ? [statement.expression] : []);
        const candidate = assignments.find((assignment) => assignment.operator === "=" && assignment.right.type === "ObjectExpression");
        if (!candidate || candidate.right.type !== "ObjectExpression") return {};
        const { values, ownershipSafe } = objectMetadata(candidate.right);
        // Display the literal declaration even when surrounding writes prevent a migration alias.
        const result: RetiredMetadata = { name: values.name ?? values.platform, version: values.version, author: values.author };
        let safe = assignments.length === 1 && ownershipSafe;
        safe = walk(program, (node) => {
            // A module/exports binding can shadow the CommonJS export being inspected.
            if (node.type === "VariableDeclarator") {
                const declaration = node as Node & { id: Node };
                if (!walk(declaration.id, (part) => part.type !== "Identifier" || !["module", "exports"].includes(propertyName(part) as string))) return false;
            }
            if ((node.type === "FunctionDeclaration" || node.type === "ClassDeclaration")
                && ["module", "exports"].includes(propertyName((node as Node & { id: Node }).id) as string)) return false;
            if (node.type === "AssignmentExpression" && (node as Node & { left: Node }).left.type === "Identifier"
                && ["module", "exports"].includes(propertyName((node as Node & { left: Node }).left) as string)) return false;
            // Earlier nested UMD libraries are superseded by the final direct export.
            // Later references could modify or expose the exported owner, including in handlers.
            if (node.start > candidate.start && node.type === "Identifier" && ["module", "exports"].includes(propertyName(node) as string)) {
                if (node.start < candidate.left.end) return true;
                return false;
            }
            return true;
        }) && safe;
        if (safe) result.platform = values.platform;
        return result;
    } catch {
        return {};
    }
}
