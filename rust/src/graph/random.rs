pub struct Mt19937 {
    words: [u32; 624],
    index: usize,
}
impl Mt19937 {
    pub fn new(seed: u32) -> Self {
        let mut words = [0u32; 624];
        words[0] = seed;
        for i in 1..624 {
            words[i] = 1812433253u32
                .wrapping_mul(words[i - 1] ^ (words[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        Self { words, index: 624 }
    }
    // CPython seeds from little-endian 32-bit words of the absolute integer.
    #[cfg(crg_native_igraph)]
    pub(crate) fn from_words(key: &[u32]) -> Self {
        let mut rng = Self::new(19_650_218);
        let mut i = 1;
        let mut j = 0;
        for _ in 0..624.max(key.len()) {
            let previous = rng.words[i - 1];
            rng.words[i] = (rng.words[i] ^ (previous ^ (previous >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            if i == 624 {
                rng.words[0] = rng.words[623];
                i = 1;
            }
            j = (j + 1) % key.len();
        }
        for _ in 1..624 {
            let previous = rng.words[i - 1];
            rng.words[i] = (rng.words[i]
                ^ (previous ^ (previous >> 30)).wrapping_mul(1_566_083_941))
            .wrapping_sub(i as u32);
            i += 1;
            if i == 624 {
                rng.words[0] = rng.words[623];
                i = 1;
            }
        }
        rng.words[0] = 1u32 << 31;
        rng
    }

    pub fn draw(&mut self) -> u32 {
        if self.index == 624 {
            for i in 0..624 {
                let y = (self.words[i] & 0x8000_0000) | (self.words[(i + 1) % 624] & 0x7fff_ffff);
                self.words[i] = self.words[(i + 397) % 624]
                    ^ (y >> 1)
                    ^ if y & 1 == 1 { 0x9908_b0df } else { 0 };
            }
            self.index = 0;
        }
        let mut y = self.words[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }
    pub fn unit(&mut self) -> f64 {
        (((self.draw() >> 5) as u64 * 67_108_864 + (self.draw() >> 6) as u64) as f64)
            / 9_007_199_254_740_992.0
    }
}
