import comments from "@eslint-community/eslint-plugin-eslint-comments";
import ts from "typescript-eslint";

export default [
  {
    files: ["**/*.{js,mjs,ts}"],
    languageOptions: { parser: ts.parser },
    plugins: { "@eslint-community/eslint-comments": comments },
    rules: {
      "@eslint-community/eslint-comments/no-unlimited-disable": "error",
      "@eslint-community/eslint-comments/require-description": "error",
      "no-empty": "error",
    },
  },
  {
    // Parser samples intentionally reference missing runners and imports.
    files: ["code-review-graph-vscode/**/*.ts"],
    languageOptions: {
      parser: ts.parser,
      parserOptions: { project: "./.github/tsconfig.lint.json" },
    },
    plugins: { "@typescript-eslint": ts.plugin },
    rules: {
      "@typescript-eslint/switch-exhaustiveness-check": "error",
      "@typescript-eslint/no-unsafe-return": "error",
      "@typescript-eslint/no-unsafe-call": "error",
    },
  },
];
