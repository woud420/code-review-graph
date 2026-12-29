module.exports = {
  forbidden: [
    {
      // Node builtins resolve to bare names such as "fs", even for node:fs.
      name: "webview-no-host-builtins",
      severity: "error",
      from: {},
      to: { dependencyTypes: ["core"] },
    },
    {
      name: "webview-no-host",
      severity: "error",
      from: { path: "^src/webview/graph[.]ts$" },
      to: { reachable: true, path: "^(src/(backend/|extension[.])|vscode$|node_modules/(vscode|@types/vscode)/)" },
    },
  ],
  options: {
    doNotFollow: { path: "node_modules" },
    tsConfig: { fileName: "tsconfig.json" },
  },
};
