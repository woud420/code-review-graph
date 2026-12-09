use std::{env, fs, path::PathBuf, process::Command};

pub fn prepare() {
    println!("cargo:rustc-check-cfg=cfg(crg_full_grammars)");
    for key in [
        "CRG_FULL_GRAMMARS",
        "CRG_GRAMMAR_CACHE",
        "CRG_GRAMMAR_SDIST",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=grammar-pack");
    let target = env::var("TARGET").unwrap();
    let supported = target == env::var("HOST").unwrap()
        && (target.contains("-linux-") || target.ends_with("-apple-darwin"));
    let enabled = match env::var("CRG_FULL_GRAMMARS").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        Err(_) => supported && env::var("PROFILE").as_deref() == Ok("release"),
        Ok(other) => panic!("CRG_FULL_GRAMMARS must be 0 or 1, got {other}"),
    };
    if !enabled {
        return;
    }
    assert!(
        supported,
        "the full grammar build requires a native Linux or macOS toolchain"
    );
    let cache = env::var_os("CRG_GRAMMAR_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let cargo = env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| env::home_dir().map(|home| home.join(".cargo")))
                .expect("provide CARGO_HOME or CRG_GRAMMAR_CACHE");
            cargo.join("crg-grammar-cache")
        });
    if let Some(archive) = env::var_os("CRG_GRAMMAR_SDIST") {
        println!(
            "cargo:rerun-if-changed={}",
            PathBuf::from(archive).display()
        );
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let cc = cc::Build::new().get_compiler();
    let jobs = env::var("NUM_JOBS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 6);
    let status = Command::new("bash")
        .arg("grammar-pack/build.sh")
        .arg(cache)
        .arg(&out)
        .arg(cc.path())
        .arg(jobs.to_string())
        .status()
        .expect("launch grammar-pack compiler");
    assert!(status.success(), "could not build the pinned language pack");
    let languages = include_str!("languages.txt");
    let mut bindings = String::from("unsafe extern \"C\" {\n");
    for language in languages.lines() {
        bindings.push_str(&format!("fn crg_pack_{language}() -> *const ();\n"));
    }
    bindings.push_str("}\npub(super) fn get(name: &str) -> Option<tree_sitter::Language> {\nlet entry = match name {\n");
    for language in languages.lines() {
        bindings.push_str(&format!("{language:?} => crg_pack_{language},\n"));
    }
    bindings.push_str("_ => return None,\n};\nSome(unsafe { tree_sitter_language::LanguageFn::from_raw(entry) }.into())\n}\n");
    fs::write(out.join("grammar_pack.rs"), bindings).expect("write language pack bindings");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=crg_pack");
    println!("cargo:rustc-cfg=crg_full_grammars");
}
