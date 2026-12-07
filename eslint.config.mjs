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
                ...globals.es2022,
            },
        },
    },
    {
        files: ["src/**/*.{ts,tsx}"],
        plugins: {
            import: importPlugin,
            "@stylistic": stylistic,
            "react-hooks": reactHooks,
            "jsx-a11y-x": jsxA11y,
        },
        rules: {
            "@typescript-eslint/no-explicit-any": "warn",
            "@stylistic/quotes": ["error", "double"],
            "@stylistic/object-curly-spacing": ["error", "always"],
            "@stylistic/indent": ["error", 4],
            "@stylistic/semi": ["error", "always"],
            "@stylistic/comma-dangle": ["error", "always-multiline"],
            "@stylistic/brace-style": ["error", "1tbs"],
            "import/no-duplicates": "error",
            "import/no-self-import": "error",
            "import/no-useless-path-segments": "error",
            "@typescript-eslint/no-unused-vars": ["error", {
                argsIgnorePattern: "^_",
                varsIgnorePattern: "^_",
            }],
            "no-console": "warn",
            "react-hooks/rules-of-hooks": "error",
            "react-hooks/exhaustive-deps": "warn",
            ...jsxA11y.configs.recommended.rules,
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
