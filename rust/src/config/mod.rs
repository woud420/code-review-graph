mod jsonc;
pub(crate) mod typescript;

pub use jsonc::parse as parse_jsonc;

mod numeric;
pub use numeric::{env_float, env_int};

pub fn serial_parse(files: usize) -> bool {
    files < 8 || std::env::var("CRG_SERIAL_PARSE").as_deref() == Ok("1")
}
