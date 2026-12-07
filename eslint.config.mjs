import globals from "globals";
import js from "@eslint/js";
import tseslint from "typescript-eslint";
import importPlugin from "eslint-plugin-import-x";
import stylistic from "@stylistic/eslint-plugin";
import reactHooks from "eslint-plugin-react-hooks";
import jsxA11y from "eslint-plugin-jsx-a11y-x";

export default [
    js.configs.recommended,
    ...tseslint.configs.recommended,
    {
        languageOptions: {
            globals: {
                ...globals.browser,
                ...globals.node,
                ...globals.es2022,
            },
        },
    },
    {
        files: ["src/**/*.{ts,tsx,js,jsx}"],
        plugins: {
            import: importPlugin,
            "@stylistic": stylistic,
            "react-hooks": reactHooks,
            "jsx-a11y-x": jsxA11y,
        },
        rules: {
            "@typescript-eslint/ban-ts-comment": "off",
            "@typescript-eslint/no-var-requires": "warn",
            "import/no-unresolved": "off",
            "@typescript-eslint/no-empty-interface": "off",
            "@typescript-eslint/no-explicit-any": "off",
            "@typescript-eslint/no-empty-function": "warn",
            "no-empty": "warn",
            "no-useless-catch": "warn",
            "no-useless-assignment": "off",
            "preserve-caught-error": "off",
            "prefer-const": "warn",
            "@stylistic/quotes": ["warn", "double"],
            "@stylistic/object-curly-spacing": ["error", "always"],
            "@stylistic/indent": ["error", 4],
            "@stylistic/semi": ["error", "always"],
            "@stylistic/comma-dangle": ["error", "always-multiline"],
            "@stylistic/brace-style": ["error", "1tbs"],
            "import/no-duplicates": "error",
            "import/no-self-import": "error",
            "import/no-useless-path-segments": "error",
            "@typescript-eslint/no-unused-vars": ["warn", {
                argsIgnorePattern: "^_",
                varsIgnorePattern: "^_",
            }],
            "@typescript-eslint/no-non-null-assertion": "warn",
            "no-console": "warn",
            "react-hooks/rules-of-hooks": "error",
            "react-hooks/exhaustive-deps": "warn",
        },
    },
    {
        files: ["src/renderer*/**/*.{ts,tsx,js,jsx}"],
        languageOptions: {
            globals: {
                ...globals.browser,
            },
        },
        rules: {
            ...jsxA11y.configs.recommended.rules,
            "jsx-a11y-x/click-events-have-key-events": "off",
            "jsx-a11y-x/interactive-supports-focus": "off",
            "jsx-a11y-x/no-static-element-interactions": "off",
        },
        settings: {
            "jsx-a11y": {
                components: {
                    A: "a",
                },
            },
        },
    },
    {
        files: ["src/common/store.ts"],
        rules: {
            "react-hooks/rules-of-hooks": "off",
        },
    },
    {
        files: ["src/**/*.d.ts"],
        rules: {
            "@stylistic/indent": "off",
            "@stylistic/comma-dangle": "off",
            "@typescript-eslint/no-explicit-any": "off",
            "@typescript-eslint/no-empty-object-type": "off",
            "@typescript-eslint/no-unused-vars": ["warn", {
                argsIgnorePattern: "^_",
                varsIgnorePattern: "^_",
            }],
        },
    },
    {
        ignores: [
            "node_modules/**",
            "dist/**",
            "target/**",
            "rust/**",
            "src-tauri/**",
            "src/amll-core/**",
            "test/**",
        ],
    },
];
