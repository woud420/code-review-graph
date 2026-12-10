import * as path from 'node:path';

type Parameter = string | number;
type Row = unknown;
interface Statement {
  all(...params: Parameter[]): Row[] | Promise<Row[]>;
  get(...params: Parameter[]): Row | undefined | Promise<Row | undefined>;
}
export interface ReadonlyDatabase {
  prepare(sql: string): Statement;
  close(): void | Promise<void>;
}

interface LegacyDatabase {
  all(sql: string, params: Parameter[], callback: (err: Error | null, rows: Row[]) => void): void;
  get(sql: string, params: Parameter[], callback: (err: Error | null, row?: Row) => void): void;
  close(callback: (err: Error | null) => void): void;
  configure(option: 'busyTimeout', milliseconds: number): void;
}

export async function openReadonly(file: string, appRoot?: string): Promise<ReadonlyDatabase> {
  let builtin;
  try {
    builtin = require('node:sqlite') as {
      DatabaseSync: new (file: string, options: { readOnly: boolean }) => ReadonlyDatabase & { exec(sql: string): void };
    };
  } catch (error) {
    if (!['ERR_UNKNOWN_BUILTIN_MODULE', 'MODULE_NOT_FOUND'].includes((error as NodeJS.ErrnoException).code ?? '')) {
      throw error;
    }
  }
  if (builtin) {
    const db = new builtin.DatabaseSync(file, { readOnly: true });
    db.exec('PRAGMA busy_timeout=5000');
    return db;
  }

  // Older extension hosts ship their own Electron-compatible SQLite for VS Code's state database.
  for (const modules of ['node_modules', 'node_modules.asar']) {
    if (!appRoot) { break; }
    let legacy;
    try {
      legacy = require(path.join(appRoot, modules, '@vscode', 'sqlite3')) as {
        OPEN_READONLY: number;
        Database: new (file: string, flags: number, callback: (error: Error | null) => void) => LegacyDatabase;
      };
    } catch {
      continue;
    }
    const db = await new Promise<LegacyDatabase>((resolve, reject) => {
      const connection = new legacy.Database(file, legacy.OPEN_READONLY, err => err ? reject(err) : resolve(connection));
    });
    db.configure('busyTimeout', 5000);
    return {
      prepare: sql => ({
        all: (...params) => new Promise<Row[]>((resolve, reject) =>
          db.all(sql, params, (err, rows) => err ? reject(err) : resolve(rows))),
        get: (...params) => new Promise<Row | undefined>((resolve, reject) =>
          db.get(sql, params, (err, row) => err ? reject(err) : resolve(row))),
      }),
      close: () => new Promise<void>((resolve, reject) => db.close(err => err ? reject(err) : resolve())),
    };
  }
  throw new Error('This editor does not include a compatible SQLite reader. Update the editor or open this workspace in VS Code to read the graph.');
}
