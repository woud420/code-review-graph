use anyhow::Result;
use rusqlite::{Connection, params};

pub(super) struct Vector {
    id: i64,
    kind: String,
    components: Vec<f32>,
    norm: f64,
}

fn visit(
    conn: &Connection,
    provider: &str,
    kind: Option<&str>,
    mut accept: impl FnMut(i64, &[u8], &str),
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT n.id,e.vector,n.kind FROM embeddings e JOIN nodes n ON n.qualified_name=e.qualified_name
         WHERE e.provider=?1 AND (?2 IS NULL OR n.kind=?2) ORDER BY e.rowid",
    )?;
    let mut rows = stmt.query(params![provider, kind])?;
    while let Some(row) = rows.next()? {
        accept(
            row.get(0)?,
            row.get_ref(1)?.as_blob()?,
            row.get_ref(2)?.as_str()?,
        );
    }
    Ok(())
}

fn decode(data: &[u8], dims: usize) -> impl Iterator<Item = f32> {
    let valid = if data.len() == dims * 4 { data } else { &[] };
    valid
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_ne_bytes)
}

pub(super) fn load(conn: &Connection, provider: &str, dims: usize) -> Result<Vec<Vector>> {
    let mut rows = Vec::new();
    visit(conn, provider, None, |id, data, kind| {
        let components: Vec<_> = decode(data, dims).collect();
        let norm = components
            .iter()
            .map(|&v| f64::from(v).powi(2))
            .sum::<f64>()
            .sqrt();
        rows.push(Vector {
            id,
            kind: kind.to_owned(),
            components,
            norm,
        });
    })?;
    Ok(rows)
}

pub(super) fn rank(
    conn: &Connection,
    provider: &str,
    query: &[f64],
    kind: Option<&str>,
    limit: usize,
    cached: Option<&[Vector]>,
) -> Result<Vec<(i64, f64)>> {
    let norm = query.iter().map(|v| v * v).sum::<f64>().sqrt();
    let mut ranked = Vec::new();
    let mut score = |id, dot, row_norm| {
        let similarity = if norm > 0. && row_norm > 0. {
            dot / (norm * row_norm)
        } else {
            0.
        };
        ranked.push((id, similarity));
    };
    if let Some(rows) = cached {
        for row in rows.iter().filter(|v| kind.is_none_or(|k| v.kind == k)) {
            let dot = row
                .components
                .iter()
                .zip(query)
                .map(|(&v, q)| f64::from(v) * q)
                .sum::<f64>();
            score(row.id, dot, row.norm);
        }
    } else {
        visit(conn, provider, kind, |id, data, _| {
            let mut dot = 0.;
            let mut ss = 0.;
            for (component, q) in decode(data, query.len()).zip(query) {
                let f = f64::from(component);
                dot += q * f;
                ss += f * f;
            }
            score(id, dot, ss.sqrt());
        })?;
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked.truncate(limit);
    Ok(ranked)
}
