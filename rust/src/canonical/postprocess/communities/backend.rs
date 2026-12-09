use crate::random::Mt19937;
use anyhow::{Result, ensure};
use std::{
    ffi::{CString, c_char, c_void},
    sync::{Mutex, OnceLock},
};

unsafe extern "C" {
    fn crg_igraph_open(library: *const c_char) -> i32;
    fn crg_igraph_partition(
        n: i64,
        m: i64,
        pairs: *const [i64; 2],
        weights: *const f64,
        resolution: f64,
        rng: *mut c_void,
        result: *mut i64,
    ) -> i32;
}

pub(super) fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let override_path = std::env::var_os("CRG_IGRAPH_LIBRARY");
        let value = override_path
            .as_ref()
            .and_then(|p| CString::new(p.as_encoded_bytes()).ok());
        // Only this initialization touches the loader; igraph lives for the rest of the process.
        unsafe { crg_igraph_open(value.as_ref().map_or(std::ptr::null(), |s| s.as_ptr())) != 0 }
    })
}

fn seed_words() -> Vec<u32> {
    let Ok(seed) = std::env::var("CRG_LEIDEN_SEED") else {
        return vec![42];
    };
    let normalized = seed.trim();
    let digits = normalized.strip_prefix(['-', '+']).unwrap_or(normalized);
    let mut words = vec![0u32];
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || digits.len() - digits.bytes().filter(|&b| b == b'_').count() > 4300
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    {
        eprintln!("WARNING: Invalid integer for CRG_LEIDEN_SEED, using default 42");
        return vec![42];
    }
    for byte in digits.bytes().filter(|&b| b != b'_') {
        let mut carry = u64::from(byte - b'0');
        for word in &mut words {
            let value = u64::from(*word) * 10 + carry;
            *word = value as u32;
            carry = value >> 32;
        }
        if carry != 0 {
            words.push(carry as u32);
        }
    }
    words
}

#[unsafe(no_mangle)]
extern "C" fn crg_leiden_bits(state: *mut c_void) -> u32 {
    // The C adapter calls this only while it holds the exclusive stack-local generator.
    unsafe { (&mut *state.cast::<Mt19937>()).draw() }
}

#[unsafe(no_mangle)]
extern "C" fn crg_leiden_random(state: *mut c_void) -> f64 {
    unsafe { (&mut *state.cast::<Mt19937>()).unit() }
}

pub(super) fn partition(
    n: usize,
    pairs: &[[i64; 2]],
    weights: &[f64],
    resolution: f64,
) -> Result<Vec<usize>> {
    // igraph's default RNG and error handler can be global in builds without TLS.
    static CALL: Mutex<()> = Mutex::new(());
    let _guard = CALL.lock().unwrap_or_else(|e| e.into_inner());
    let mut rng = Mt19937::from_words(&seed_words());
    let mut ids = vec![0_i64; n];
    let status = unsafe {
        crg_igraph_partition(
            n.try_into()?,
            pairs.len().try_into()?,
            pairs.as_ptr(),
            weights.as_ptr(),
            resolution,
            (&raw mut rng).cast(),
            ids.as_mut_ptr(),
        )
    };
    ensure!(status == 0, "igraph Leiden failed with error {status}");
    ids.into_iter()
        .map(|id| {
            ensure!(
                (0..n as i64).contains(&id),
                "invalid igraph community ID {id}"
            );
            Ok(id as usize)
        })
        .collect()
}
