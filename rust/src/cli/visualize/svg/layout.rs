use std::collections::BTreeSet;

use code_review_graph_rs::random::Mt19937;

type Point = [f64; 2];

fn bounds(points: &[Point]) -> (Point, Point) {
    points.iter().fold(
        ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]),
        |(lo, hi), p| {
            (
                [lo[0].min(p[0]), lo[1].min(p[1])],
                [hi[0].max(p[0]), hi[1].max(p[1])],
            )
        },
    )
}

pub(super) fn positions(edges: &[BTreeSet<usize>]) -> Vec<Point> {
    let n = edges.len();
    if n < 2 {
        return vec![[450., 345.]; n];
    }
    let mut rng = Mt19937::new(42);
    let mut positions = (0..n).map(|_| [rng.unit(), rng.unit()]).collect::<Vec<_>>();
    if n >= 500 {
        super::energy::minimize(&mut positions, edges);
    } else {
        force(&mut positions, edges);
    }
    project(&mut positions);
    positions
}

fn force(positions: &mut Vec<Point>, edges: &[BTreeSet<usize>]) {
    let n = positions.len();
    let (lo, hi) = bounds(positions);
    let mut temperature = (hi[0] - lo[0]).max(hi[1] - lo[1]) * 0.1;
    let cooling = temperature / 51.;
    let k = 2. / (n as f64).sqrt();
    for _ in 0..50 {
        let mut next = positions.clone();
        let mut norm = 0.;
        for (i, &[x, y]) in positions.iter().enumerate() {
            let mut force = [0., 0.];
            for &[ox, oy] in positions.iter() {
                let (dx, dy) = (x - ox, y - oy);
                let distance = dx.hypot(dy).max(0.01);
                let strength = k * k / distance.powi(2);
                force[0] += dx * strength;
                force[1] += dy * strength;
            }
            for &other in &edges[i] {
                let [ox, oy] = positions[other];
                let (dx, dy) = (x - ox, y - oy);
                let strength = dx.hypot(dy).max(0.01) / k;
                force[0] -= dx * strength;
                force[1] -= dy * strength;
            }
            let step = temperature / force[0].hypot(force[1]).max(0.01);
            let (dx, dy) = (force[0] * step, force[1] * step);
            next[i] = [x + dx, y + dy];
            norm += dx * dx + dy * dy;
        }
        *positions = next;
        temperature -= cooling;
        if norm.sqrt() / (n as f64) < 1e-4 {
            break;
        }
    }
}

fn project(positions: &mut [Point]) {
    let (lo, hi) = bounds(positions);
    let proportion = |v: f64, a: f64, b: f64| if a == b { 0.5 } else { (v - a) / (b - a) };
    for p in positions {
        *p = [
            40. + 820. * proportion(p[0], lo[0], hi[0]),
            640. - 590. * proportion(p[1], lo[1], hi[1]),
        ];
    }
}
