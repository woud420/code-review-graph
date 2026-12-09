use anyhow::Result;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use tree_sitter::{Node, Parser};

type Variable = (String, String);

enum Argument {
    Name(Variable),
    Class(String),
}
struct Pass {
    target: String,
    index: usize,
    via_instance: bool,
    keyword: Option<String>,
    arg: Argument,
}
#[derive(Default)]
pub(super) struct Arguments {
    classes: HashSet<String>,
    imports: HashMap<(String, usize), String>,
    aliases: HashMap<Variable, String>,
    methods: HashSet<String>,
    functions: HashMap<(String, usize, String), String>,
    callees: HashMap<(String, usize), Vec<String>>,
    params: HashMap<String, Vec<String>>,
    /// Only unconstrained parameters are candidates for dynamic lookup.
    dynamic: HashSet<Variable>,
    types: HashMap<Variable, HashSet<String>>,
    passes: Vec<Pass>,
}
fn text<'a>(n: Node<'_>, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}
fn field<'a>(n: Node<'_>, key: &str, src: &'a [u8]) -> &'a str {
    n.child_by_field_name(key)
        .map(|v| text(v, src))
        .unwrap_or("")
}
impl Arguments {
    pub(super) fn read(db: &Connection, parser: &mut Parser) -> Result<Self> {
        let mut result = Self::default();
        let mut files = Vec::new();
        let mut query = db.prepare("SELECT kind,qualified_name,name,file_path,line_end,parent_name FROM nodes WHERE language='python'")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let qn: String = row.get(1)?;
            let name: String = row.get(2)?;
            let file: String = row.get(3)?;
            match kind.as_str() {
                "File" => files.push(file),
                "Class" => {
                    result.classes.insert(qn);
                }
                "Function" | "Test" => {
                    if row.get::<_, Option<String>>(5)?.is_some() {
                        result.methods.insert(qn.clone());
                    }
                    result
                        .functions
                        .insert((file, row.get::<_, i64>(4)? as usize, name), qn);
                }
                _ => {}
            }
        }
        let mut query = db.prepare("SELECT source_qualified,line,target_qualified,json_extract(extra,'$.receiver'),json_extract(extra,'$.receiver_binding'),json_extract(extra,'$.bare_call_target'),json_extract(extra,'$.call_resolution') FROM edges WHERE kind='CALLS' AND file_path GLOB '*.py'")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            let line = row.get::<_, i64>(1)? as usize;
            let target: String = row.get(2)?;
            if !target.contains("::") {
                continue;
            }
            let receiver: Option<String> = row.get(3)?;
            let binding: Option<String> = row.get(4)?;
            let bare: Option<String> = row.get(5)?;
            let resolved: Option<String> = row.get(6)?;
            if let Some(rec) = receiver
                && (resolved.as_deref() == Some("jedi")
                    || (bare.is_none() && binding.as_deref() == Some("class")))
                && result.methods.contains(&target)
                && let Some((owner, _)) = target.rsplit_once('.')
            {
                result
                    .types
                    .entry((source.clone(), rec))
                    .or_default()
                    .insert(owner.to_owned());
            }
            result
                .callees
                .entry((source, line))
                .or_default()
                .push(target);
        }
        let mut imports = db.prepare("SELECT file_path,line,target_qualified FROM edges WHERE kind='IMPORTS_FROM' AND file_path GLOB '*.py' AND target_qualified GLOB '*.py'")?;
        for row in imports.query_map([], |r| {
            Ok(((r.get(0)?, r.get::<_, i64>(1)? as usize), r.get(2)?))
        })? {
            let (key, value) = row?;
            result.imports.insert(key, value);
        }
        for path in files {
            if let Ok(src) = fs::read(&path)
                && let Some(tree) = parser.parse(&src, None)
            {
                result.walk(tree.root_node(), &src, &path, &path);
            }
        }
        result.propagate();
        Ok(result)
    }

    fn walk(&mut self, node: Node<'_>, src: &[u8], file: &str, outer: &str) {
        let function = if node.kind() == "function_definition" {
            self.functions
                .get(&(
                    file.to_owned(),
                    node.end_position().row + 1,
                    field(node, "name", src).to_owned(),
                ))
                .cloned()
        } else {
            None
        };
        let scope = function.as_deref().unwrap_or(outer);
        match node.kind() {
            "function_definition" => self.parameters(node, src, scope),
            "import_from_statement" => self.imports(node, src, file, scope),
            "call" => self.call(node, src, scope),
            "assignment" => {
                if let Some(left) = node
                    .child_by_field_name("left")
                    .filter(|n| n.kind() == "identifier")
                    && let Some(right) = node.child_by_field_name("right")
                    && let Some(Argument::Class(class)) = self.argument(right, src, scope)
                {
                    self.types
                        .entry((scope.to_owned(), text(left, src).to_owned()))
                        .or_default()
                        .insert(class);
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.walk(child, src, file, scope);
        }
    }

    fn imports(&mut self, node: Node<'_>, src: &[u8], file: &str, scope: &str) {
        let Some(module) = self
            .imports
            .get(&(file.to_owned(), node.start_position().row + 1))
        else {
            return;
        };
        let mut cursor = node.walk();
        for item in node.children_by_field_name("name", &mut cursor) {
            let (name, alias) = if item.kind() == "aliased_import" {
                (field(item, "name", src), field(item, "alias", src))
            } else {
                let n = text(item, src);
                (n, n)
            };
            self.aliases.insert(
                (scope.to_owned(), alias.to_owned()),
                format!("{module}::{name}"),
            );
        }
    }

    fn qualified(&self, scope: &str, name: &str) -> String {
        let file = scope.split_once("::").map_or(scope, |(p, _)| p);
        self.aliases
            .get(&(scope.to_owned(), name.to_owned()))
            .or_else(|| self.aliases.get(&(file.to_owned(), name.to_owned())))
            .cloned()
            .unwrap_or_else(|| format!("{file}::{name}"))
    }

    fn parameters(&mut self, node: Node<'_>, src: &[u8], scope: &str) {
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return;
        };
        let mut names = Vec::new();
        let mut positional = true;
        let mut cursor = parameters.walk();
        for p in parameters.named_children(&mut cursor) {
            if p.kind() == "keyword_separator" || text(p, src).starts_with('*') {
                positional = false;
                continue;
            }
            let name = if p.kind() == "identifier" {
                Some(p)
            } else {
                p.child_by_field_name("name")
                    .or_else(|| p.named_child(0))
                    .filter(|n| n.kind() == "identifier")
            };
            let Some(name) = name else { continue };
            let name = text(name, src).to_owned();
            let var = (scope.to_owned(), name.clone());
            let annotation = field(p, "type", src).trim_matches(['\'', '"']);
            let name_of_type = annotation.rsplit('.').next().unwrap_or(annotation);
            if annotation.is_empty() || name_of_type == "Any" {
                self.dynamic.insert(var);
            } else {
                let class = self.qualified(scope, annotation);
                if self.classes.contains(&class) {
                    self.types.entry(var).or_default().insert(class);
                }
            }
            if positional {
                names.push(name);
            }
        }
        self.params.insert(scope.to_owned(), names);
    }

    fn argument(&self, arg: Node<'_>, src: &[u8], scope: &str) -> Option<Argument> {
        match arg.kind() {
            "identifier" => Some(Argument::Name((
                scope.to_owned(),
                text(arg, src).to_owned(),
            ))),
            "call" => {
                let function = arg.child_by_field_name("function")?;
                // Use the resolved constructor edge, including imported aliases.
                let class = self.qualified(scope, text(function, src));
                if !self.classes.contains(&class) {
                    return None;
                }
                let calls = self
                    .callees
                    .get(&(scope.to_owned(), function.start_position().row + 1))?;
                calls.contains(&class).then_some(Argument::Class(class))
            }
            _ => None,
        }
    }

    fn call(&mut self, node: Node<'_>, src: &[u8], scope: &str) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        let name = match function.kind() {
            "identifier" => text(function, src),
            "attribute" => field(function, "attribute", src),
            _ => return,
        };
        let pos = (scope.to_owned(), function.start_position().row + 1);
        let Some(callees) = self.callees.get(&pos) else {
            return;
        };
        let qualified = self.qualified(scope, name);
        let mut matching = callees.iter().filter(|q| {
            q.as_str() == qualified
                || q.rsplit_once("::")
                    .is_some_and(|(_, n)| n.rsplit('.').next() == Some(name))
        });
        let Some(target) = matching.next().cloned() else {
            return;
        };
        if matching.any(|v| v != &target) {
            return;
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let receiver = field(function, "object", src);
        let via_instance =
            !receiver.is_empty() && !self.classes.contains(&self.qualified(scope, receiver));
        let mut cursor = args.walk();
        for (index, arg) in args.named_children(&mut cursor).enumerate() {
            let (keyword, value) = match arg.kind() {
                "list_splat" | "dictionary_splat" => break,
                "keyword_argument" => {
                    let Some(v) = arg.child_by_field_name("value") else {
                        continue;
                    };
                    (Some(field(arg, "name", src).to_owned()), v)
                }
                _ => (None, arg),
            };
            if let Some(arg) = self.argument(value, src, scope) {
                self.passes.push(Pass {
                    target: target.clone(),
                    index,
                    via_instance,
                    keyword,
                    arg,
                });
            }
        }
    }

    fn propagate(&mut self) {
        let mut links = HashMap::<Variable, Vec<Variable>>::new();
        for pass in self.passes.drain(..) {
            let Some(params) = self.params.get(&pass.target) else {
                continue;
            };
            let bound = self.methods.contains(&pass.target)
                && params
                    .first()
                    .is_some_and(|s| s == "cls" || (s == "self" && pass.via_instance));
            let Some(param) = pass
                .keyword
                .as_ref()
                .or_else(|| params.get(pass.index + usize::from(bound)))
            else {
                continue;
            };
            let dest = (pass.target, param.clone());
            if !self.dynamic.contains(&dest) {
                continue;
            }
            match pass.arg {
                Argument::Name(source) => {
                    links.entry(source).or_default().push(dest);
                }
                Argument::Class(class) => {
                    self.types.entry(dest).or_default().insert(class);
                }
            }
        }
        let mut work = self.types.keys().cloned().collect::<VecDeque<_>>();
        while let Some(src) = work.pop_front() {
            if let Some(dests) = links.get(&src) {
                let types = self.types[&src].clone();
                for dest in dests {
                    let out = self.types.entry(dest.clone()).or_default();
                    let old = out.len();
                    out.extend(types.iter().cloned());
                    if old != out.len() {
                        work.push_back(dest.clone());
                    }
                }
            }
        }
    }

    pub(super) fn method(
        &self,
        scope: &str,
        receiver: &str,
        name: &str,
        enclosing_binding: bool,
    ) -> Option<String> {
        let var = (scope.to_owned(), receiver.to_owned());
        if !enclosing_binding && !self.dynamic.contains(&var) {
            return None;
        }
        let types = self.types.get(&var)?;
        if types.len() != 1 {
            return None;
        }
        let target = format!("{}.{}", types.iter().next()?, name);
        self.methods.contains(&target).then_some(target)
    }
}
