use super::{children, field, text};
use crate::model::go::{GoFacts, Package};
use std::{collections::HashSet, path::Path};
use tree_sitter::Node;

fn platform_file(path: &Path) -> bool {
    // Go also reserves historical GOOS/GOARCH suffixes, independent of the host.
    const PLATFORMS: &str = "aix android darwin dragonfly freebsd hurd illumos ios js linux nacl
        netbsd openbsd plan9 solaris wasip1 windows zos 386 amd64 amd64p32 arm armbe arm64 arm64be
        loong64 mips mipsle mips64 mips64le mips64p32 mips64p32le ppc ppc64 ppc64le riscv riscv64
        s390 s390x sparc sparc64 wasm";
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let stem = stem.strip_suffix("_test").unwrap_or(stem);
    stem.starts_with(['.', '_'])
        || stem
            .rsplit_once('_')
            .is_some_and(|(_, suffix)| PLATFORMS.split_ascii_whitespace().any(|p| p == suffix))
}

fn build_directive(comment: &str) -> bool {
    matches!(
        comment
            .strip_prefix("//")
            .and_then(|s| s.split_ascii_whitespace().next()),
        Some("go:build" | "+build")
    )
}

#[derive(Default)]
pub(super) struct Imports<'s> {
    aliases: HashSet<&'s str>,
    dot: bool,
}

impl Imports<'_> {
    pub(super) fn shadows(&self, name: &str) -> bool {
        self.aliases.contains(name) || (self.dot && name.starts_with(char::is_uppercase))
    }
}

pub(super) fn collect<'s>(
    path: &Path,
    root: Node<'_>,
    s: &'s str,
    facts: &mut GoFacts,
) -> Imports<'s> {
    let mut imports = Imports::default();
    let mut package = Package {
        constrained: platform_file(path),
        ..Default::default()
    };
    for n in children(root) {
        match n.kind() {
            "package_clause" => {
                if let Some(id) = children(n)
                    .into_iter()
                    .find(|v| v.kind() == "package_identifier")
                {
                    package.name = text(id, s).into();
                }
            }
            "comment" => package.constrained |= build_directive(text(n, s)),
            "function_declaration" => {
                if let Some(name) = field(n, "name", s).filter(|v| !matches!(*v, "_" | "init")) {
                    package
                        .functions
                        .entry(name.into())
                        .and_modify(|v| *v = false)
                        .or_insert(true);
                }
            }
            "import_declaration" | "const_declaration" | "type_declaration" | "var_declaration" => {
                let mut group = children(n);
                while let Some(spec) = group.pop() {
                    match spec.kind() {
                        "import_spec" => {
                            if let Some(path) = field(spec, "path", s) {
                                let module = path.trim_matches(['"', '`']);
                                package.constrained |= module == "C";
                                if let Some(alias) = field(spec, "name", s) {
                                    package.aliases.insert(module.into(), alias.into());
                                }
                                facts
                                    .imports
                                    .push((spec.start_position().row + 1, module.into()));
                            }
                            if let Some(alias) = field(spec, "name", s) {
                                imports.dot |= alias == ".";
                                imports.aliases.insert(alias);
                            }
                        }
                        "const_spec" | "type_alias" | "type_spec" | "var_spec" => {
                            for name in spec.children_by_field_name("name", &mut spec.walk()) {
                                if spec
                                    .child_by_field_name("type")
                                    .is_some_and(|ty| ty.kind() == "interface_type")
                                {
                                    package.interfaces.push(text(name, s).into());
                                }
                                package.functions.insert(text(name, s).into(), false);
                            }
                        }
                        k if k.ends_with("_spec_list") => group.extend(children(spec)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if !root.has_error() && !matches!(package.name.as_str(), "" | "_") {
        facts.package = Some(package);
    }
    imports
}
