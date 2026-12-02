import { parse, type Node, type ObjectExpression, type MemberExpression } from "acorn";

export interface RetiredMetadata { platform?: string; declaredPlatform?: string; name?: string; version?: string; author?: string }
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
type StaticValue = string | number | boolean | null;

/** Resolve only primitive expressions and preceding top-level const bindings. */
function staticResolver(program: ReturnType<typeof parse>, before: number) {
    const bindings = new Map<string, Node>();
    for (const statement of program.body) {
        if (statement.start >= before) break;
        if (statement.type !== "VariableDeclaration" || statement.kind !== "const") continue;
        for (const declaration of statement.declarations) {
            if (declaration.id.type === "Identifier" && declaration.init) bindings.set(declaration.id.name, declaration.init);
        }
    }
    let remaining = 4096;
    function resolve(node: Node, depth = 0): StaticValue | undefined {
        if (--remaining < 0 || depth > 32) return undefined;
        const expression = node as Node & {
            value?: unknown; name: string; operator: string; argument: Node;
            left: Node; right: Node; test: Node; consequent: Node; alternate: Node;
        };
        const next = (part: Node) => resolve(part, depth + 1);
        if (node.type === "Literal") {
            const value = expression.value;
            if (value === null || typeof value === "boolean" || typeof value === "number" && Number.isFinite(value)
                || typeof value === "string" && value.length <= 4096) return value as StaticValue;
        }
        if (node.type === "Identifier") {
            const initializer = bindings.get(expression.name);
            // Later declarations, self references and cycles cannot supply an initialized value.
            if (initializer && initializer.end < node.start) return next(initializer);
        }
        if (node.type === "ConditionalExpression") {
            const test = next(expression.test);
            if (test !== undefined) return next(test ? expression.consequent : expression.alternate);
        }
        if (node.type === "UnaryExpression" && expression.operator === "!") {
            const value = next(expression.argument);
            if (value !== undefined) return !value;
        }
        if (node.type === "LogicalExpression") {
            const left = next(expression.left);
            if (left === undefined) return undefined;
            if (expression.operator === "&&") return left ? next(expression.right) : left;
            if (expression.operator === "||") return left ? left : next(expression.right);
            if (expression.operator === "??") return left === null ? next(expression.right) : left;
        }
        if (node.type === "BinaryExpression" && expression.operator === "+") {
            const left = next(expression.left), right = next(expression.right);
            if (left === undefined || right === undefined) return undefined;
            if (typeof left === "string" || typeof right === "string") {
                const value = String(left) + String(right);
                return value.length <= 4096 ? value : undefined;
            }
            if (typeof left === "number" && typeof right === "number" && Number.isFinite(left + right)) return left + right;
        }
        return undefined;
    }
    return resolve;
}
function objectMetadata(object: ObjectExpression, resolve: (node: Node) => StaticValue | undefined) {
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
        const value = resolve(property.value);
        if (property.kind !== "init" || property.method || typeof value !== "string" || !value.trim()
            || value.length > (field === "platform" ? 128 : 512)
            || [...value].some((character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127)) continue;
        values[field] = value;
    }
    return { values, ownershipSafe };
}

/** Parse syntax only: no legacy module, getter, import, template or handler is executed. */
export function readRetiredMetadata(source: string): RetiredMetadata {
    try {
        const program = parse(source, { ecmaVersion: "latest", sourceType: "script", allowHashBang: true });
        const assignments = program.body.flatMap((statement) => statement.type === "ExpressionStatement"
            && statement.expression.type === "AssignmentExpression" && isModuleExports(statement.expression.left)
            ? [statement.expression] : []);
        const candidate = assignments.find((assignment) => assignment.operator === "=" && assignment.right.type === "ObjectExpression");
        if (!candidate || candidate.right.type !== "ObjectExpression") return {};
        const { values, ownershipSafe } = objectMetadata(candidate.right, staticResolver(program, candidate.start));
        // Display the static declaration even when surrounding writes prevent a migration alias.
        const result: RetiredMetadata = { name: values.name ?? values.platform, version: values.version, author: values.author };
        const bindingsSafe = walk(program, (node) => {
            // A module/exports binding can shadow the CommonJS export being inspected.
            if (node.type === "VariableDeclarator") {
                const declaration = node as Node & { id: Node };
                if (!walk(declaration.id, (part) => part.type !== "Identifier" || !["module", "exports"].includes(propertyName(part) as string))) return false;
            }
            if ((node.type === "FunctionDeclaration" || node.type === "ClassDeclaration")
                && ["module", "exports"].includes(propertyName((node as Node & { id: Node }).id) as string)) return false;
            if (node.type === "AssignmentExpression" && (node as Node & { left: Node }).left.type === "Identifier"
                && ["module", "exports"].includes(propertyName((node as Node & { left: Node }).left) as string)) return false;
            return true;
        });
        if (assignments.length === 1 && ownershipSafe && bindingsSafe && values.platform) result.declaredPlatform = values.platform;
        const safe = walk(program, (node) => {
            // Earlier nested UMD libraries are superseded by the final direct export.
            // Later references could modify or expose the exported owner, including in handlers.
            if (node.start > candidate.start && node.type === "Identifier" && ["module", "exports"].includes(propertyName(node) as string)) {
                if (node.start < candidate.left.end) return true;
                return false;
            }
            return true;
        }) && assignments.length === 1 && ownershipSafe && bindingsSafe;
        if (safe) result.platform = values.platform;
        return result;
    } catch {
        return {};
    }
}
