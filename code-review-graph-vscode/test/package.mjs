import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';
import { DatabaseSync } from 'node:sqlite';
import { downloadAndUnzipVSCode, resolveCliArgsFromVSCodeExecutablePath, runTests } from '@vscode/test-electron';

const project = fileURLToPath(new URL('..', import.meta.url));
const host = process.env.VSCODE_EXECUTABLE_PATH || await downloadAndUnzipVSCode(process.argv[2] || 'stable');
const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'crg-vsix-')));
const workspace = path.join(dir, 'workspace');
const installed = path.join(dir, 'extensions');
const profile = path.join(dir, 'profile');
const options = [`--extensions-dir=${installed}`, `--user-data-dir=${profile}`];
let writer;
try {
  const vsix = process.env.CRG_VSIX_OUT || path.join(dir, 'extension.vsix');
  execFileSync(process.execPath, [path.join(project, 'node_modules/@vscode/vsce/vsce'), 'package', '--out', vsix],
    { cwd: project, stdio: 'inherit' });
  const [cli, ...args] = resolveCliArgsFromVSCodeExecutablePath(host, { reuseMachineInstall: true });
  execFileSync(cli, [...args, '--install-extension', vsix, ...options], { stdio: 'inherit', timeout: 60000 });
  const graph = path.join(workspace, '.code-review-graph');
  fs.mkdirSync(graph, { recursive: true });
  writer = new DatabaseSync(path.join(graph, 'graph.db'));
  writer.exec(fs.readFileSync(path.join(project, '../rust/src/canonical/schema.sql'), 'utf8'));
  writer.exec("INSERT INTO metadata VALUES('schema_version','15'); PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0");
  const harness = path.join(dir, 'harness');
  fs.mkdirSync(harness);
  fs.writeFileSync(path.join(harness, 'package.json'), JSON.stringify({
    publisher: 'test', name: 'vsix-verification', version: '1.0.0', engines: { vscode: '^1.85.0' },
  }));
  await runTests({
    vscodeExecutablePath: host,
    extensionDevelopmentPath: harness,
    extensionTestsPath: path.join(project, 'test/host.cjs'),
    launchArgs: [workspace, ...options, '--disable-gpu', '--disable-telemetry', '--skip-welcome'],
    extensionTestsEnv: { CRG_TEST_NODE: process.execPath, CRG_TEST_EXTENSIONS: installed, CRG_TEST_WORKSPACE: workspace },
  });
  assert.equal(writer.prepare("SELECT value FROM metadata WHERE key='schema_version'").get().value, '15');
} finally {
  writer?.close();
  fs.rmSync(dir, { recursive: true, force: true });
}
