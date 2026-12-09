mod log;
use std::collections::BTreeSet;

// NumPy's contiguous float32 reduction uses eight partial sums in 128-value
// leaves. Rounding the energy differently changes SciPy's line search.
fn numpy_sum(data: &[f32]) -> f32 {
    if data.len() < 8 {
        return data.iter().copied().fold(-0., |a, b| a + b);
    }
    if data.len() <= 128 {
        let mut lanes: [f32; 8] = data[..8].try_into().unwrap();
        let (blocks, tail) = data[8..].as_chunks::<8>();
        for block in blocks {
            for (lane, v) in lanes.iter_mut().zip(block) {
                *lane += v;
            }
        }
        let [a, b, c, d, e, f, g, h] = lanes;
        let sum = ((a + b) + (c + d)) + ((e + f) + (g + h));
        return tail.iter().copied().fold(sum, |a, b| a + b);
    }
    let mid = data.len() / 2 / 8 * 8;
    numpy_sum(&data[..mid]) + numpy_sum(&data[mid..])
}

struct Graph {
    adjacency: Vec<Vec<(usize, f64)>>,
    groups: Vec<Vec<usize>>,
    k: f64,
    log: fn(f32) -> f32,
}

impl Graph {
    fn new(edges: &[BTreeSet<usize>]) -> Self {
        let mut adjacency = vec![Vec::new(); edges.len()];
        for (i, targets) in edges.iter().enumerate() {
            for &j in targets {
                adjacency[i].push((j, 0.5));
                adjacency[j].push((i, 0.5));
            }
        }
        let mut visited = vec![false; edges.len()];
        let mut groups = Vec::new();
        for i in 0..edges.len() {
            if visited[i] {
                continue;
            }
            let mut group = Vec::new();
            let mut stack = vec![i];
            visited[i] = true;
            while let Some(v) = stack.pop() {
                group.push(v);
                for &(j, _) in &adjacency[v] {
                    if !visited[j] {
                        visited[j] = true;
                        stack.push(j);
                    }
                }
            }
            groups.push(group);
        }
        Self {
            adjacency,
            groups,
            k: 2.0 / (edges.len() as f64).sqrt(),
            log: log::kernel(),
        }
    }

    fn evaluate(&self, x: &[f64], gradient: &mut [f64]) -> f64 {
        // The reference starts with a float32 sparse adjacency matrix. SciPy
        // evaluates the objective at float32 points and optimizes in float64.
        let points: Vec<_> = x
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| [p[0] as f32, p[1] as f32])
            .collect();
        gradient.fill(0.);
        let k2 = (self.k * self.k) as f32;
        let mut cost = 0.;
        let mut logs = Vec::new();
        for (i, &[x, y]) in points.iter().enumerate() {
            let g = &mut gradient[2 * i..2 * i + 2];
            let mut weights = vec![0.; points.len()];
            for &(j, weight) in &self.adjacency[i] {
                weights[j] += weight;
            }
            for (j, &[u, v]) in points.iter().enumerate() {
                let (dx, dy) = (x - u, y - v);
                let r2 = (dx * dx + dy * dy).max(1e-10);
                let distance = r2.sqrt();
                let attraction = weights[j] * f64::from(distance);
                let scale = attraction / self.k - f64::from(k2 / r2);
                g[0] += scale * f64::from(dx);
                g[1] += scale * f64::from(dy);
                cost += attraction * f64::from(r2) / (3. * self.k);
                logs.push((self.log)(distance));
            }
            g[0] *= 2.;
            g[1] *= 2.;
            if (i + 1) % 500 == 0 || i + 1 == points.len() {
                cost -= f64::from(k2 * numpy_sum(&logs));
                logs.clear();
            }
        }
        for group in &self.groups {
            for axis in 0..2 {
                let offset = group
                    .iter()
                    .map(|&i| f64::from(points[i][axis]))
                    .sum::<f64>()
                    / group.len() as f64
                    - 0.5;
                for &i in group {
                    gradient[2 * i + axis] += offset;
                }
                cost += 0.5 * group.len() as f64 * offset * offset;
            }
        }
        cost
    }
}

pub(super) fn minimize(points: &mut [[f64; 2]], edges: &[BTreeSet<usize>]) {
    // The reference C solver retains mutable Fortran work variables between calls.
    static SOLVER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SOLVER.lock().unwrap_or_else(|poison| poison.into_inner());
    let graph = Graph::new(edges);
    let x = points.as_flattened_mut();
    for p in x.iter_mut() {
        *p = f64::from(*p as f32);
    }
    let n = x.len();
    // SciPy L-BFGS-B defaults: ten corrections, no bounds, maxiter=50.
    let m = 10;
    let bounds = vec![0.; n];
    let unbounded = vec![0; n];
    let mut gradient = vec![0.; n];
    let mut workspace = vec![0.; (2 * m + 5) * n + 11 * m * m + 8 * m];
    let mut indices = vec![0; 3 * n];
    let (mut integers, mut floats, mut flags) = ([0; 44], [0.; 29], [0; 4]);
    let (mut task, mut line_search, mut cost, mut iteration) = (1, 0, 0., 0);
    let nvars = n as std::ffi::c_long;
    let history = m as std::ffi::c_long;
    loop {
        // Array sizes and task values follow the L-BFGS-B 3.0 reverse-communication ABI.
        unsafe {
            lbfgsb::setulb(
                &nvars,
                &history,
                x.as_mut_ptr(),
                bounds.as_ptr(),
                bounds.as_ptr(),
                unbounded.as_ptr(),
                &mut cost,
                gradient.as_mut_ptr(),
                &1e7,
                &1e-4,
                workspace.as_mut_ptr(),
                indices.as_mut_ptr(),
                &mut task,
                &-1,
                &mut line_search,
                flags.as_mut_ptr(),
                integers.as_mut_ptr(),
                floats.as_mut_ptr(),
            );
        }
        match task {
            10..=15 => cost = graph.evaluate(x, &mut gradient),
            2 if iteration < 49 => iteration += 1,
            _ => break,
        }
    }
}
