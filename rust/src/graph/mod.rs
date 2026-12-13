mod csharp;
mod csharp_index;
pub mod discovery;
mod go;
mod java;
mod php;
mod python;
pub mod random;

use crate::model::{BuildReport, Hit, Import, ParsedFile, Stats};
use crate::parser::parse_file_in_repo;
use anyhow::{Context, Result, ensure};
pub(crate) use python::annotation_name;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const APPLICATION_ID: i64 = 0x43524752; // "CRGR", distinct from the Python database.
pub(crate) const SCHEMA_VERSION: i64 = if cfg!(crg_full_grammars) { 18 } else { 17 };
const CALL_SITES: &str = "CREATE TABLE call_sites (
    source_file TEXT NOT NULL, source TEXT NOT NULL, raw_target TEXT NOT NULL,
    target_file TEXT NOT NULL, target TEXT NOT NULL, line INTEGER NOT NULL,
    occurrences INTEGER NOT NULL, property_read INTEGER NOT NULL,
    PRIMARY KEY(source_file,source,raw_target,target_file,target,line))";
const MODULE: &str = "<module>";
const JS_EXTENSIONS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

const SCHEMA: &str = "
CREATE TABLE metadata(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE files(path TEXT PRIMARY KEY, hash TEXT NOT NULL, facts TEXT NOT NULL);
CREATE TABLE symbols(
    file TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    name TEXT NOT NULL, kind TEXT NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL,
    PRIMARY KEY(file, name, start_line)
);
CREATE INDEX symbols_by_name ON symbols(name);
CREATE TABLE calls(
    source_file TEXT NOT NULL, source TEXT NOT NULL, target_file TEXT NOT NULL, target TEXT NOT NULL,
    line INTEGER NOT NULL, PRIMARY KEY(source_file, source, target_file, target, line)
);
CREATE INDEX calls_by_target ON calls(target_file, target);";

pub struct Graph {
    conn: Connection,
}

fn validate(conn: &Connection) -> Result<()> {
    let app: i64 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(
        app == APPLICATION_ID,
        "this is not a code-review-graph-rs database"
    );
    // Since v8, even cache versions require the full grammar pack.
    ensure!(
        (1..=SCHEMA_VERSION).contains(&version)
            && (version < 8 || version % 2 == 1 || cfg!(crg_full_grammars)),
        "unsupported Rust graph schema {version}"
    );
    Ok(())
}

impl Graph {
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(15))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let tables: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='table'",
                [],
                |r| r.get(0),
            )?;
            if tables == 0 {
                tx.execute_batch(SCHEMA)?;
                tx.execute_batch(CALL_SITES)?;
                tx.pragma_update(None, "application_id", APPLICATION_ID)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            validate(&tx)?;
            tx.commit()?;
        }
        Ok(Self { conn })
    }

    pub fn open_existing(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {} for reading", path.display()))?;
        conn.busy_timeout(Duration::from_secs(15))?;
        validate(&conn)?;
        let built: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM metadata WHERE key='root')",
            [],
            |row| row.get(0),
        )?;
        ensure!(built, "this graph has not completed its first build");
        Ok(Self { conn })
    }

    pub fn stats(&self) -> Result<Stats> {
        stats(&self.conn)
    }

    pub fn sync(&mut self, root: &Path, rebuild: bool) -> Result<BuildReport> {
        self.sync_matching(root, rebuild, |_| true)
    }

    pub(crate) fn sync_matching(
        &mut self,
        root: &Path,
        rebuild: bool,
        include: impl Fn(&str) -> bool,
    ) -> Result<BuildReport> {
        self.sync_paths(
            root,
            rebuild,
            source_files(root)?.into_iter().filter(|file| include(file)),
        )
        .map(|(report, _)| report)
    }

    pub(crate) fn sync_paths(
        &mut self,
        root: &Path,
        rebuild: bool,
        files: impl Iterator<Item = String>,
    ) -> Result<(BuildReport, csharp_index::Projects)> {
        let root = fs::canonicalize(root).with_context(|| format!("opening {}", root.display()))?;
        ensure!(root.is_dir(), "repository path must be a directory");
        let root_name = root.to_str().context("repository path is not UTF-8")?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous_root: Option<String> = tx
            .query_row("SELECT value FROM metadata WHERE key='root'", [], |r| {
                r.get(0)
            })
            .optional()?;
        ensure!(
            rebuild || previous_root.as_deref().is_none_or(|s| s == root_name),
            "this graph belongs to a different repository; run build to replace it"
        );
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            tx.execute_batch("DROP TABLE IF EXISTS call_sites")?;
            tx.execute_batch(CALL_SITES)?;
        }
        let rebuild = rebuild || version != SCHEMA_VERSION;
        tx.execute(
            "INSERT INTO metadata VALUES('root', ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [root_name],
        )?;

        let mut old = {
            let mut query = tx.prepare("SELECT path,hash FROM files")?;
            let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<HashMap<String, String>>>()?
        };
        let mut files_parsed = 0;
        let mut files_unchanged = 0;
        let mut dbt = crate::parser::sql::dbt::Projects::default();
        let custom = crate::parser::custom::Registry::load(&root);
        let mut projects = csharp_index::Projects::default();
        for file in files {
            let path = Path::new(&file);
            if file.ends_with(".cs")
                && let Some(dir) = path.parent()
            {
                projects.observe_directory(&root, dir);
            }
            let bytes = fs::read(root.join(&file)).with_context(|| format!("reading {file}"))?;
            let hash = blake3::hash(&bytes).to_hex().to_string();
            let previous_hash = old.remove(&file);
            let sql = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(crate::parser::sql::supports);
            let membership = sql.then(|| dbt.membership(&root, path)).flatten();
            if !rebuild && previous_hash.as_deref() == Some(&hash) {
                let same_context = !sql || tx.query_row(
                    "SELECT json_extract(facts,'$.sql.dbt_membership') IS ? FROM files WHERE path=?",
                    params![membership, file], |r| r.get::<_, bool>(0)
                )?;
                if same_context {
                    files_unchanged += 1;
                    continue;
                }
            }
            let source = crate::parser::decode(path, &bytes)
                .with_context(|| format!("{file} is not UTF-8"))?;
            let source = source.as_ref();
            let facts = (if let Some(facts) = custom.parse(path, source) {
                facts
            } else if sql {
                crate::parser::sql::parse(path, source, membership)
            } else {
                parse_file_in_repo(path, source, Some(&root))
            })
            .with_context(|| format!("parsing {file}"))?;
            store_file(&tx, &file, &hash, &facts, source.lines().count())?;
            files_parsed += 1;
        }
        let files_deleted = old.len();
        for path in old.keys() {
            tx.execute("DELETE FROM files WHERE path=?", [path])?;
        }
        let project_changes = projects.update_snapshot(&tx)?;
        if rebuild || files_parsed > 0 || files_deleted > 0 || project_changes.is_some() {
            resolve_graph(&tx, &projects)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        let Stats {
            files,
            symbols,
            edges,
        } = stats(&tx)?;
        tx.commit()?;
        Ok((
            BuildReport {
                files_parsed,
                files_deleted,
                files_unchanged,
                files,
                symbols,
                edges,
            },
            projects,
        ))
    }

    pub fn symbols(&self, query: &str) -> Result<Vec<Hit>> {
        let sql = "SELECT file,name,kind,start_line,end_line FROM symbols
                   WHERE instr(lower(name),lower(?1))>0 OR instr(lower(file||'::'||name),lower(?1))>0
                   ORDER BY file,start_line,name";
        let mut stmt = self.conn.prepare(sql)?;
        let results = stmt
            .query_map([query], row_hit)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(results)
    }

    fn seeds(&self, query: &str) -> Result<Vec<Hit>> {
        let sql = "SELECT file,name,kind,start_line,end_line FROM symbols
                   WHERE file||'::'||name=?1 OR file=?1 OR name=?1
                   ORDER BY file,start_line,name";
        let mut stmt = self.conn.prepare(sql)?;
        let results = stmt
            .query_map([query], row_hit)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(results)
    }

    fn neighbors(&self, file: &str, name: &str, incoming: bool) -> Result<Vec<Hit>> {
        let sql = if incoming {
            "SELECT DISTINCT s.file,s.name,s.kind,s.start_line,s.end_line
             FROM calls c JOIN symbols s ON s.file=c.source_file AND s.name=c.source
             WHERE c.target_file=? AND c.target=?"
        } else {
            "SELECT DISTINCT s.file,s.name,s.kind,s.start_line,s.end_line
             FROM calls c JOIN symbols s ON s.file=c.target_file AND s.name=c.target
             WHERE c.source_file=? AND c.source=?"
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let results = stmt
            .query_map([file, name], row_hit)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(results)
    }

    fn adjacent(&self, query: &str, incoming: bool) -> Result<Vec<Hit>> {
        let snapshot = self.conn.unchecked_transaction()?;
        let mut results = BTreeSet::new();
        for hit in self.seeds(query)? {
            results.extend(self.neighbors(&hit.file, &hit.name, incoming)?);
        }
        snapshot.commit()?;
        Ok(results.into_iter().collect())
    }

    pub fn callers(&self, query: &str) -> Result<Vec<Hit>> {
        self.adjacent(query, true)
    }

    pub fn callees(&self, query: &str) -> Result<Vec<Hit>> {
        self.adjacent(query, false)
    }

    pub fn impact(&self, query: &str, depth: usize) -> Result<Vec<Hit>> {
        let snapshot = self.conn.unchecked_transaction()?;
        let mut frontier = self.seeds(query)?;
        let mut seen: BTreeSet<_> = frontier.iter().cloned().collect();
        let mut reached = Vec::new();
        for _ in 0..depth {
            let mut next = Vec::new();
            for hit in frontier {
                for caller in self.neighbors(&hit.file, &hit.name, true)? {
                    if seen.insert(caller.clone()) {
                        next.push(caller);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            next.sort();
            reached.extend(next.iter().cloned());
            frontier = next;
        }
        snapshot.commit()?;
        Ok(reached)
    }
}

fn row_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<Hit> {
    Ok(Hit {
        file: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        start_line: row.get(3)?,
        end_line: row.get(4)?,
    })
}

fn stats(conn: &Connection) -> Result<Stats> {
    Ok(conn.query_row(
        "SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM symbols),
        (SELECT count(*) FROM calls)",
        [],
        |r| {
            Ok(Stats {
                files: r.get(0)?,
                symbols: r.get(1)?,
                edges: r.get(2)?,
            })
        },
    )?)
}

fn source_files(root: &Path) -> Result<Vec<String>> {
    discovery::Inventory::source_files(root)
}

fn store_file(
    tx: &Transaction<'_>,
    file: &str,
    hash: &str,
    facts: &ParsedFile,
    line_count: usize,
) -> Result<()> {
    tx.execute(
        "INSERT INTO files VALUES(?,?,?) ON CONFLICT(path) DO UPDATE
                SET hash=excluded.hash,facts=excluded.facts",
        params![file, hash, serde_json::to_string(facts)?],
    )?;
    tx.execute("DELETE FROM symbols WHERE file=?", [file])?;
    let mut stmt = tx.prepare_cached("INSERT OR IGNORE INTO symbols VALUES(?,?,?,?,?)")?;
    for sym in &facts.symbols {
        stmt.execute(params![
            file,
            sym.name,
            sym.kind,
            i64::try_from(sym.start_line)?,
            i64::try_from(sym.end_line)?
        ])?;
    }
    if facts.calls.iter().any(|c| c.caller == MODULE) {
        stmt.execute(params![
            file,
            MODULE,
            "File",
            1,
            i64::try_from(line_count.max(1))?
        ])?;
    }
    Ok(())
}

type Target = (String, String);

struct Module {
    facts: ParsedFile,
    symbol_counts: HashMap<String, usize>,
}

impl Module {
    fn new(facts: ParsedFile) -> Self {
        let mut symbol_counts = HashMap::new();
        for symbol in &facts.symbols {
            *symbol_counts.entry(symbol.name.clone()).or_default() += 1;
        }
        Self {
            facts,
            symbol_counts,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Binding {
    Local,
    Imported,
    Exported,
}

fn member_name(binding: &str, suffix: &str) -> Option<String> {
    match (binding, suffix) {
        ("*", "") => None,
        ("*", member) => Some(member.to_owned()),
        (name, "") => Some(name.to_owned()),
        (name, member) => Some(format!("{name}.{member}")),
    }
}

struct Resolver {
    php: php::Methods,
    python: HashMap<String, python::Scope>,
    csharp: csharp_index::Bindings,
    ts_paths: crate::config::typescript::TsPaths,
    modules: BTreeMap<String, Module>,
}

fn import_suffix<'a>(name: &'a str, local: &str) -> Option<&'a str> {
    if local.is_empty() {
        return None;
    }
    let rest = name.strip_prefix(local)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix('.')
    }
}

impl Resolver {
    fn imported_target(&self, file: &str, import: &Import, suffix: &str) -> Option<Target> {
        let member = member_name(&import.imported, suffix)?;
        if crate::parser::has_extension(file, "py") {
            self.python_import(file, import, suffix, member)
        } else {
            Some((self.module_path(file, &import.module)?, member))
        }
    }

    fn module_path(&self, from: &str, specifier: &str) -> Option<String> {
        if !specifier.starts_with("./") && !specifier.starts_with("../") {
            return self
                .ts_paths
                .resolve(from, specifier, |p| self.modules.contains_key(p));
        }
        let mut base = PathBuf::from(from).parent()?.to_owned();
        for component in Path::new(specifier).components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => base.push(part),
                Component::ParentDir if base.pop() => {}
                _ => return None,
            }
        }
        let base = base.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
        let mut candidates = vec![base.clone()];
        let replacements: &[&str] = match Path::new(&base).extension().and_then(|p| p.to_str()) {
            Some("js") => &["ts", "tsx", "jsx"],
            Some("mjs") => &["mts"],
            Some("cjs") => &["cts"],
            Some("jsx") => &["tsx"],
            _ => &[],
        };
        for ext in replacements {
            candidates.push(
                Path::new(&base)
                    .with_extension(ext)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        for ext in JS_EXTENSIONS {
            candidates.push(format!("{base}.{ext}"));
        }
        for ext in JS_EXTENSIONS {
            candidates.push(format!("{base}/index.{ext}"));
        }
        candidates
            .into_iter()
            .find(|p| self.modules.contains_key(p))
    }

    fn resolve_binding(&self, origin: &str, name: &str, line: usize) -> Option<Target> {
        self.resolve_from(Binding::Local, origin, name, line)
    }

    fn resolve_from(
        &self,
        start: Binding,
        origin: &str,
        name: &str,
        line: usize,
    ) -> Option<Target> {
        // A barrel can both traverse a cycle and reach the same declaration by
        // different routes. Track lookup states and compare terminal identities.
        let mut pending = vec![(start, origin.to_owned(), name.to_owned())];
        let mut seen = HashSet::new();
        let mut resolved = None;
        while let Some(state) = pending.pop() {
            if !seen.insert(state.clone()) {
                continue;
            }
            let (binding, file, name) = state;
            let module = &self.modules[&file];
            let (head, tail) = name.split_once('.').unwrap_or((&name, ""));
            match binding {
                Binding::Local | Binding::Imported => {
                    if binding == Binding::Local
                        && let Some(count) = module.symbol_counts.get(&name)
                    {
                        let target = (file, name);
                        if *count != 1 || resolved.as_ref().is_some_and(|other| other != &target) {
                            return None;
                        }
                        resolved = Some(target);
                        continue;
                    }
                    let local = module
                        .facts
                        .python
                        .scoped_imports
                        .iter()
                        .filter(|i| {
                            file == origin
                                && i.start <= line
                                && line <= i.end
                                && import_suffix(&name, &i.binding.local).is_some()
                        })
                        .min_by_key(|i| i.end - i.start);
                    let imports = if let Some(scoped) = local {
                        std::slice::from_ref(&scoped.binding)
                    } else {
                        &module.facts.imports[..]
                    };
                    let longest = imports
                        .iter()
                        .filter(|i| import_suffix(&name, &i.local).is_some())
                        .map(|i| i.local.len())
                        .max();
                    for import in imports.iter().filter(|i| Some(i.local.len()) == longest) {
                        if let Some(suffix) = import_suffix(&name, &import.local)
                            && let Some((other, target)) =
                                self.imported_target(&file, import, suffix)
                        {
                            pending.push((Binding::Exported, other, target));
                        }
                    }
                }
                Binding::Exported => {
                    let explicit = module.facts.exports.iter().any(|e| e.name == head);
                    for export in &module.facts.exports {
                        let target = if explicit && export.name == head {
                            let Some(target) = member_name(&export.local, tail) else {
                                continue;
                            };
                            target
                        } else if !explicit && export.name == "*" && head != "default" {
                            name.clone()
                        } else {
                            continue;
                        };
                        match &export.module {
                            Some(specifier) => {
                                if let Some(other) = self.module_path(&file, specifier) {
                                    pending.push((Binding::Exported, other, target));
                                }
                            }
                            None => pending.push((Binding::Local, file.clone(), target)),
                        }
                    }
                }
            }
        }
        resolved
    }

    fn resolve(&self, file: &str, caller: &str, name: &str, line: usize) -> Option<Target> {
        let sql = &self.modules[file].facts.sql;
        if !sql.declarations.is_empty() {
            let method = name.rsplit('.').next()?;
            let mut candidates = sql.declarations.iter().filter(|(_, d)| d.name == method);
            let (identity, _) = candidates.next()?;
            return candidates
                .next()
                .is_none()
                .then(|| (file.into(), identity.clone()));
        }
        if crate::parser::has_extension(file, "rs")
            && let Some((class, method)) = name.rsplit_once("::")
        {
            return self.resolve_binding(file, &format!("{class}.{method}"), line);
        }
        if let Some(site) = self.modules[file].facts.syntax.site(caller, name, line) {
            if crate::parser::has_extension(file, "java")
                && let Some(target) = self.java_constructor(file, site)
            {
                return Some(target);
            }
            if crate::parser::has_extension(file, "php") {
                return self.php_call(file, site);
            }
            if crate::parser::has_extension(file, "cs") {
                return self.csharp_call(file, site);
            }
            return site
                .target
                .as_ref()
                .map(|target| (file.into(), target.clone()));
        }
        if crate::parser::has_extension(file, "rs") && !name.contains(['.', ':']) {
            let facts = &self.modules[file].facts;
            if facts.syntax.rust_module_items.contains(name) {
                return self.resolve_binding(file, name, line);
            }
            // An inline module's functions are absent from the file's unqualified scope.
            // For remaining bare calls the reference chooses the first same-file name.
            return facts
                .symbols
                .iter()
                .find(|s| {
                    matches!(s.kind.as_str(), "Function" | "Test" | "Class" | "Type")
                        && s.name.rsplit('.').next() == Some(name)
                })
                .map(|s| (file.to_owned(), s.name.clone()));
        }
        if let Some(site) = self.modules[file].facts.cfamily.site(caller, name, line) {
            return site.target.as_ref().map(|n| (file.into(), n.clone()));
        }
        if let Some((class, method)) = name.rsplit_once('.')
            && !self.modules[file].facts.typescript.bases.is_empty()
        {
            let mut stack = vec![(file.to_owned(), class.to_owned())];
            let mut seen = HashSet::new();
            while let Some((path, owner)) = stack.pop() {
                if !seen.insert((path.clone(), owner.clone())) {
                    continue;
                }
                let candidate = format!("{owner}.{method}");
                if self.modules[&path].symbol_counts.get(&candidate) == Some(&1) {
                    return Some((path, candidate));
                }
                if let Some(parents) = self.modules[&path].facts.typescript.bases.get(&owner) {
                    stack.extend(
                        parents
                            .iter()
                            .filter_map(|base| self.resolve_binding(&path, base, 0)),
                    );
                }
            }
        }
        if !self.modules[file].facts.bash_imports.is_empty() {
            if let Some(local) = self.resolve_binding(file, name, line) {
                return Some(local);
            }
            let mut found = BTreeSet::new();
            for (_, path) in &self.modules[file].facts.bash_imports {
                let Some(path) = crate::parser::bash::sourced_file(file, path) else {
                    continue;
                };
                if let Some(module) = self.modules.get(&path)
                    && module.symbol_counts.get(name) == Some(&1)
                {
                    found.insert((path, name.to_owned()));
                }
            }
            if found.len() == 1 {
                return found.pop_first();
            }
            return None;
        }
        if let Some(scope) = self.python.get(file) {
            return self.python_call(scope, file, caller, name, line);
        }
        let mut scope = caller;
        loop {
            let qualified = format!("{scope}.{name}");
            if let Some(count) = self.modules[file].symbol_counts.get(&qualified) {
                return (*count == 1).then(|| (file.to_owned(), qualified));
            }
            let Some((parent, _)) = scope.rsplit_once('.') else {
                break;
            };
            if self.modules[file]
                .facts
                .symbols
                .iter()
                .any(|s| s.name == parent && s.kind == "Class")
            {
                break;
            }
            scope = parent;
        }
        self.resolve_binding(file, name, line)
    }
}

fn resolve_graph(tx: &Transaction<'_>, projects: &csharp_index::Projects) -> Result<()> {
    let mut modules = BTreeMap::new();
    let mut query = tx.prepare("SELECT path,facts FROM files")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let file: String = row.get(0)?;
        let json: String = row.get(1)?;
        let facts = serde_json::from_str(&json)
            .with_context(|| format!("reading stored facts for {file}"))?;
        modules.insert(file, Module::new(facts));
    }
    let root: String = tx.query_row("SELECT value FROM metadata WHERE key='root'", [], |r| {
        r.get(0)
    })?;
    let ts_paths = crate::config::typescript::TsPaths::load(Path::new(&root), modules.keys());
    let csharp = csharp_index::Bindings::collect(projects, &modules);
    let php = php::Methods::collect(Path::new(&root), &modules);
    let resolver = Resolver {
        python: python::scopes(&modules),
        php,
        modules,
        ts_paths,
        csharp,
    };
    tx.execute("DELETE FROM calls", [])?;
    tx.execute("DELETE FROM call_sites", [])?;
    let mut edges = tx.prepare_cached("INSERT OR IGNORE INTO calls VALUES(?,?,?,?,?)")?;
    let mut sites = tx.prepare_cached(
        "INSERT INTO call_sites VALUES(?,?,?,?,?,?,?,?)
         ON CONFLICT(source_file,source,raw_target,target_file,target,line)
         DO UPDATE SET occurrences=occurrences+excluded.occurrences,
                       property_read=property_read OR excluded.property_read",
    )?;
    let packages = go::Packages::collect(&resolver.modules);
    let mut constructors = BTreeMap::new();
    for (file, module) in &resolver.modules {
        let go_bindings = crate::parser::has_extension(file, "go")
            .then(|| packages.bindings(tx, file, module))
            .transpose()?;
        let mut add = |caller: &str,
                       raw: &str,
                       target: Target,
                       line: usize,
                       occurrences: i64,
                       property_read: bool|
         -> Result<()> {
            let line = i64::try_from(line)?;
            edges.execute(params![file, caller, target.0, target.1, line])?;
            sites.execute(params![
                file,
                caller,
                raw,
                target.0,
                target.1,
                line,
                occurrences,
                property_read
            ])?;
            Ok(())
        };
        let mut unbound = HashMap::new();
        let mut imported = None;
        for (index, call) in module.facts.calls.iter().enumerate() {
            if (call.caller == MODULE || module.symbol_counts.get(&call.caller) == Some(&1))
                && let Some(target) = match &go_bindings {
                    Some(bindings) => bindings.resolve(index, call),
                    None if let Some(Some(specifier)) =
                        module.facts.typescript.constructor_modules.get(&index) =>
                    {
                        let target =
                            resolver.resolve_from(Binding::Imported, file, &call.callee, call.line);
                        let fallback = if target.is_none() {
                            resolver.module_path(file, specifier)
                        } else {
                            None
                        };
                        let hash = imported.get_or_insert_with(blake3::Hasher::new);
                        serde_json::to_writer(hash, &(index, &target, fallback))?;
                        target
                    }
                    None => resolver.resolve(file, &call.caller, &call.callee, call.line),
                }
            {
                add(&call.caller, &call.callee, target, call.line, 1, false)?;
            } else if !module.facts.python.members.is_empty() {
                *unbound
                    .entry((call.caller.as_str(), call.callee.as_str(), call.line))
                    .or_insert(0) += 1i64;
            }
        }
        if let Some(hash) = imported {
            constructors.insert(file, hash.finalize().to_hex().to_string());
        }
        for member in &module.facts.python.members {
            if let Some((target, getter)) = resolver.python_member(file, member) {
                // Any resolved alias suppresses the canonical writer's fallback for this raw key.
                let key = (member.caller.as_str(), member.raw.as_str(), member.line);
                let occurrences = unbound.remove(&key).unwrap_or(0) + i64::from(getter);
                add(
                    &member.caller,
                    &member.raw,
                    target,
                    member.line,
                    occurrences,
                    getter,
                )?;
            }
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO metadata(key,value) VALUES(?,?)",
        params![
            crate::model::typescript::CONSTRUCTOR_BINDINGS,
            serde_json::to_string(&constructors)?
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_reexport_wins_over_ambiguous_stars_in_a_cycle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(root.join("a.ts"), "export function run() {}")?;
        fs::write(root.join("b.ts"), "export function run() {}")?;
        fs::write(root.join("loop.ts"), "export * from './barrel';")?;
        let barrel = "export * from './a'; export * from './b'; export * from './loop';";
        fs::write(root.join("barrel.ts"), barrel)?;
        fs::write(
            root.join("consumer.ts"),
            "import * as ns from './barrel'; export function start() { ns.run(); }",
        )?;
        let mut graph = Graph::open(&root.join("graph.db"))?;
        graph.sync(root, true)?;
        assert!(graph.callees("consumer.ts::start")?.is_empty());
        fs::write(
            root.join("barrel.ts"),
            format!("{barrel} export {{run}} from './b';"),
        )?;
        let update = graph.sync(root, false)?;
        assert_eq!(update.files_parsed, 1);
        assert_eq!(
            graph
                .callees("consumer.ts::start")?
                .iter()
                .map(|h| (&*h.file, &*h.name))
                .collect::<Vec<_>>(),
            [("b.ts", "run")]
        );
        fs::remove_file(root.join("b.ts"))?;
        assert_eq!(graph.sync(root, false)?.files_deleted, 1);
        assert!(graph.callees("consumer.ts::start")?.is_empty());
        Ok(())
    }

    #[test]
    fn failed_update_preserves_previous_committed_graph() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let database = root.join("graph.db");
        let mut graph = Graph::open(&database)?;
        fs::write(root.join("a.py"), "def old(): pass\n")?;
        graph.sync(root, true)?;
        fs::write(root.join("a.py"), "def replacement(): pass\n")?;
        fs::write(root.join("z.py"), [0xff])?;
        assert!(graph.sync(root, false).is_err());
        let reader = Graph::open_existing(&database)?;
        assert_eq!(reader.symbols("old")?.len(), 1);
        assert!(reader.symbols("replacement")?.is_empty());
        assert_eq!(reader.stats()?.files, 1);
        Ok(())
    }

    #[test]
    fn ignores_build_artifacts_and_gitignored_sources_without_git_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(root.join(".gitignore"), "generated.ts\n")?;
        fs::write(root.join("generated.ts"), "export function generated() {}")?;
        fs::create_dir(root.join("target"))?;
        fs::write(root.join("target/built.rs"), "fn generated() {}")?;
        fs::write(root.join("lib.rs"), "fn source() {}")?;
        assert_eq!(source_files(root)?, ["lib.rs"]);
        Ok(())
    }
}
