use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::{NamedTempFile, tempdir_in};
use url::Url;

const REPO: &str = "sentence-transformers/all-MiniLM-L6-v2";
const REVISION: &str = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
// Public Apache-2.0 snapshot. Verify the bytes before publishing any cache files.
const ASSETS: &[(&str, u64, &str)] = &[
    (
        "1_Pooling/config.json",
        190,
        "4be450dde3b0273bb9787637cfbd28fe04a7ba6ab9d36ac48e92b11e350ffc23",
    ),
    (
        "config.json",
        612,
        "953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41",
    ),
    (
        "config_sentence_transformers.json",
        116,
        "061ca9d39661d6c6d6de5ba27f79a1cd5770ea247f8d46412a68a498dc5ac9f3",
    ),
    (
        "model.safetensors",
        90868376,
        "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db",
    ),
    (
        "modules.json",
        349,
        "84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf",
    ),
    (
        "sentence_bert_config.json",
        53,
        "fc1993fde0a95c24ec6c022539d41cf6e2f7c9721e5415d6fb6897472a9cd4b7",
    ),
    (
        "special_tokens_map.json",
        112,
        "303df45a03609e4ead04bc3dc1536d0ab19b5358db685b6f3da123d05ec200e3",
    ),
    (
        "tokenizer.json",
        466247,
        "be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037",
    ),
    (
        "tokenizer_config.json",
        350,
        "acb92769e8195aabd29b7b2137a9e6d6e25c476a4f15aa4355c233426c61576b",
    ),
    (
        "vocab.txt",
        231508,
        "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
    ),
];

fn cache() -> Result<PathBuf> {
    for key in [
        "SENTENCE_TRANSFORMERS_HOME",
        "HF_HUB_CACHE",
        "HUGGINGFACE_HUB_CACHE",
    ] {
        if let Some(dir) = env::var_os(key).filter(|s| !s.is_empty()) {
            return Ok(dir.into());
        }
    }
    for (key, suffix) in [
        ("HF_HOME", "hub"),
        ("XDG_CACHE_HOME", "huggingface/hub"),
        ("HOME", ".cache/huggingface/hub"),
    ] {
        if let Some(dir) = env::var_os(key).filter(|s| !s.is_empty()) {
            return Ok(PathBuf::from(dir).join(suffix));
        }
    }
    bail!("set HF_HUB_CACHE to a writable model cache directory")
}

fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn offline() -> bool {
    ["HF_HUB_OFFLINE", "TRANSFORMERS_OFFLINE"].iter().any(|k| {
        env::var(k)
            .is_ok_and(|s| matches!(s.to_ascii_uppercase().as_str(), "1" | "ON" | "TRUE" | "YES"))
    })
}

pub(super) fn locate(name: &str) -> Result<PathBuf> {
    if Path::new(name).is_dir() {
        return Ok(PathBuf::from(name));
    }
    let (org, id) = name
        .split_once('/')
        .unwrap_or(("sentence-transformers", name));
    ensure!(
        valid_segment(org) && valid_segment(id),
        "model directory does not exist: {name}"
    );
    let cache = cache()?.join(format!("models--{org}--{id}"));
    if format!("{org}/{id}") == REPO {
        return default_snapshot(&cache);
    }
    let revision = fs::read_to_string(cache.join("refs/main")).with_context(|| {
        format!("model {name} is not cached; provide a local sentence-transformer directory")
    })?;
    let revision = revision.trim();
    ensure!(valid_segment(revision), "invalid cached revision");
    let snapshot = cache.join("snapshots").join(revision);
    ensure!(snapshot.is_dir(), "cached snapshot missing for {name}");
    Ok(snapshot)
}

fn copy_digest(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<(u64, String)> {
    let mut digest = Sha256::new();
    let mut bytes = 0u64;
    let mut buf = [0; 65536];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        digest.update(&buf[..n]);
        bytes += n as u64;
    }
    Ok((bytes, hex::encode(digest.finalize())))
}

fn verified(root: &Path) -> Result<bool> {
    for &(name, length, hash) in ASSETS {
        let mut file = match File::open(root.join(name)) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Some Hub versions fetch only tokenizer.json, leaving legacy sidecars absent.
                if matches!(name, "vocab.txt" | "special_tokens_map.json") {
                    continue;
                }
                return Ok(false);
            }
            Err(err) => return Err(err.into()),
        };
        if file.metadata()?.len() != length {
            return Ok(false);
        }
        if copy_digest(&mut file, &mut io::sink())?.1 != hash {
            return Ok(false);
        }
    }
    Ok(true)
}

fn default_snapshot(cache: &Path) -> Result<PathBuf> {
    let snapshots = cache.join("snapshots");
    let snapshot = snapshots.join(REVISION);
    if verified(&snapshot)? {
        return Ok(snapshot);
    }
    ensure!(
        !offline(),
        "{REPO} is missing or incomplete in the offline model cache"
    );
    fs::create_dir_all(&snapshots)?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache.join(".crg-download.lock"))?;
    lock.lock()?;
    if verified(&snapshot)? {
        return Ok(snapshot);
    }
    let endpoint =
        Url::parse(&env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into()))?;
    ensure!(
        endpoint.scheme() == "https"
            || (endpoint.scheme() == "http"
                && matches!(
                    endpoint.host_str(),
                    Some("localhost" | "127.0.0.1" | "[::1]")
                )),
        "model downloads require HTTPS or a loopback mirror"
    );
    ensure!(
        endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.query().is_none()
            && endpoint.fragment().is_none(),
        "invalid model mirror URL"
    );
    let http = ureq::AgentBuilder::new()
        .https_only(endpoint.scheme() == "https")
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(120))
        .build();
    let staged = tempdir_in(&snapshots)?;
    for &(name, length, expected) in ASSETS {
        let url = format!(
            "{}/{REPO}/resolve/{REVISION}/{name}",
            endpoint.as_str().trim_end_matches('/')
        );
        let mut body = http
            .get(&url)
            .call()
            .map_err(|e| anyhow::anyhow!("downloading model asset {name}: {e}"))?
            .into_reader()
            .take(length + 1);
        let path = staged.path().join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = File::create(path)?;
        let (bytes, actual) = copy_digest(&mut body, &mut file)?;
        ensure!(
            bytes == length && actual == expected,
            "integrity check failed for model asset {name}"
        );
    }
    // Python's Hub client may have populated only part of this snapshot. Keep its other files.
    fs::create_dir_all(&snapshot)?;
    for &(name, _, _) in ASSETS {
        let dest = snapshot.join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::rename(staged.path().join(name), dest)?;
    }
    let refs = cache.join("refs");
    fs::create_dir_all(&refs)?;
    let mut head = NamedTempFile::new_in(&refs)?;
    head.write_all(REVISION.as_bytes())?;
    head.persist(refs.join("main"))?;
    Ok(snapshot)
}
