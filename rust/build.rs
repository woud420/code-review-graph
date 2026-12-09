use std::path::Path;
#[path = "grammar-pack/prepare.rs"]
mod grammar_pack;

fn leiden() {
    println!("cargo:rustc-check-cfg=cfg(crg_native_igraph)");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    if std::env::var_os("CARGO_FEATURE_LEIDEN").is_none() {
        return;
    }
    let Ok(library) = pkg_config::Config::new()
        .exactly_version("1.0.0")
        .cargo_metadata(false)
        .probe("igraph")
    else {
        println!("cargo:warning=igraph 1.0.0 headers unavailable; using file-based communities");
        return;
    };
    let source = "src/canonical/postprocess/communities/igraph.c";
    println!("cargo:rerun-if-changed={source}");
    let mut compiler = cc::Build::new();
    compiler.includes(&library.include_paths);
    compiler.std("c11").file(source).compile("crg_igraph");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-lib=dl");
    }
    println!("cargo:rustc-cfg=crg_native_igraph");
}

fn main() {
    leiden();
    grammar_pack::prepare();
    for name in ["bibtex", "embedded-template"] {
        let src = Path::new("vendor").join(format!("tree-sitter-{name}/src"));
        println!("cargo:rerun-if-changed={}", src.display());
        cc::Build::new()
            .std("c11")
            .include(&src)
            .file(src.join("parser.c"))
            .compile(&format!("crg_{}", name.replace('-', "_")));
    }
}
