const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const vscode = require('vscode');

async function within(promise, timeout, message) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(message)), timeout);
    })]);
  } finally {
    clearTimeout(timer);
  }
}

exports.run = async function () {
  const extension = vscode.extensions.getExtension('tirth8205.code-review-graph');
  assert.ok(extension);
  assert.equal(path.dirname(extension.extensionPath), process.env.CRG_TEST_EXTENSIONS);
  assert.ok(!fs.existsSync(path.join(extension.extensionPath, 'node_modules')));
  await within(extension.activate(), 20000, 'Installed extension did not activate');
  const workspace = process.env.CRG_TEST_WORKSPACE;
  const caller = path.join(workspace, 'caller.rs');
  fs.writeFileSync(caller, 'fn caller() {}\n');
  const db = path.join(workspace, '.code-review-graph', 'graph.db');
  const write = (sql, ...params) => execFileSync(process.env.CRG_TEST_NODE, [
    '-e', "const {DatabaseSync}=require('node:sqlite');const db=new DatabaseSync(process.argv[1]);" +
      "db.prepare(process.argv[2]).run(...JSON.parse(process.argv[3]));db.close()",
    db, sql, JSON.stringify(params),
  ]);
  write("INSERT INTO nodes(kind,name,qualified_name,file_path,line_start,line_end,updated_at) VALUES('Function','caller','caller',?,1,1,0)", caller);
  write("INSERT INTO edges(kind,source_qualified,target_qualified,file_path,updated_at) VALUES('CALLS','caller','called',?,0)", caller);
  assert.ok(fs.statSync(db + '-wal').size > 0);

  // Selecting the only caller exercises the installed command, its SQLite read and file navigation.
  const find = () => vscode.commands.executeCommand('codeReviewGraph.findCallers', 'called');
  async function openCaller() {
    const accept = setInterval(() => { void vscode.commands.executeCommand('workbench.action.acceptSelectedQuickOpenItem'); }, 250);
    try {
      await within(find(), 15000, 'The installed extension did not resolve the caller');
    } finally {
      clearInterval(accept);
    }
    assert.equal(vscode.window.activeTextEditor?.document.uri.fsPath, caller);
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  }
  await openCaller();

  // A newer schema must unload the same graph. Restoring it must recover without a host restart.
  write("UPDATE metadata SET value='16' WHERE key='schema_version'");
  await vscode.commands.executeCommand('codeReviewGraph.codeGraph.refresh');
  await within(find(), 3000, 'An incompatible graph still opened the caller picker');
  assert.notEqual(vscode.window.activeTextEditor?.document.uri.fsPath, caller);
  write("UPDATE metadata SET value='15' WHERE key='schema_version'");
  await vscode.commands.executeCommand('codeReviewGraph.codeGraph.refresh');
  await openCaller();
  console.log(`Installed VSIX passed activation, committed WAL reads and schema recovery on VS Code ${vscode.version}, Node ${process.versions.node}`);
};
