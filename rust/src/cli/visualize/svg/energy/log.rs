// NumPy 2.5 uses a fused rational approximation for its x86 SIMD float32
// logarithm. A one-ulp change in the sum can change L-BFGS-B's line search.
pub(super) fn kernel() -> fn(f32) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
        return numpy_x86;
    }
    f32::ln
}

#[cfg(target_arch = "x86_64")]
fn numpy_x86(distance: f32) -> f32 {
    // Distances are clamped to at least 1e-5 in the objective.
    let bits = distance.to_bits();
    let mut exponent = (bits >> 23) as i32 - 126;
    let mut mantissa = f32::from_bits((bits & 0x007f_ffff) | (126 << 23));
    if mantissa <= std::f32::consts::FRAC_1_SQRT_2 {
        mantissa *= 2.;
        exponent -= 1;
    }
    let x = mantissa - 1.;
    // Coefficients from numpy/_core/src/umath/npy_simd_data.h.
    let polynomial = |coefficients: [f32; 6]| {
        let [highest, rest @ ..] = coefficients;
        rest.into_iter()
            .fold(highest, |value, c| value.mul_add(x, c))
    };
    let p = polynomial([
        0.025_899_792,
        0.380_883_78,
        1.480_000_6,
        2.112_677_6,
        1.,
        0.,
    ]);
    let q = polynomial([
        0.005_875_095_3,
        0.154_647_63,
        0.986_494_3,
        2.453_006,
        2.612_677_6,
        1.,
    ]);
    (exponent as f32).mul_add(std::f32::consts::LN_2, p / q)
}
