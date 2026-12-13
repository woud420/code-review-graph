-- NetworkX folds all edges of an ordered pair before applying direct-only
-- filtering. A proven relationship preserves both directional weights.
WITH weighted AS (
    SELECT e.source_qualified AS src, e.target_qualified AS dst,
           coalesce(p.weight, 0.5) AS weight,
           CASE WHEN instr(e.extra, '"aop_resolved"') THEN 'outgoing'
                ELSE coalesce(p.direction, 'incoming') END AS direction,
           e.kind IN ('CALLS','REFERENCES') AND
               coalesce(e.target_resolution='unresolved',
                        NOT EXISTS(SELECT 1 FROM nodes n WHERE n.qualified_name=e.target_qualified)) AS unresolved,
           CASE WHEN e.kind='IMPORTS_FROM' AND json_valid(e.extra)
                     AND json_type(e.extra,'$.import_scope')='text' THEN p.weight END AS scoped
    FROM edges e LEFT JOIN _impact_policies p ON e.kind=p.kind
)
SELECT src, dst, max(weight) FILTER (WHERE direction='incoming'),
       max(weight) FILTER (WHERE direction='outgoing'), max(scoped)
FROM weighted GROUP BY src, dst
HAVING (NOT ?1 OR min(unresolved)=0)
   AND (max(direction!='none') OR max(scoped) IS NOT NULL)
