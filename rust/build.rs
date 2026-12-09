use std::path::Path;

fn main() {
    let src = Path::new("vendor/tree-sitter-bibtex/src");
    let parser = src.join("parser.c");
    println!("cargo:rerun-if-changed={}", parser.display());
    println!(
        "cargo:rerun-if-changed={}",
        src.join("tree_sitter/parser.h").display()
    );
    cc::Build::new()
        .std("c11")
        .include(src)
        .file(parser)
        .compile("crg_bibtex");
}
