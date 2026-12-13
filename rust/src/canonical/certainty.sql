WITH tiers AS MATERIALIZED (
    SELECT e.id,
           CASE WHEN e.kind = 'TESTED_BY' THEN e.target_resolution
                WHEN n.id IS NULL THEN 'unresolved'
                ELSE 'direct' END AS resolution,
           CASE WHEN n.id IS NULL THEN
                    CASE WHEN json_type(e.extra, '$.ambiguous_targets') IS NOT NULL
                         THEN 'AMBIGUOUS' ELSE 'UNRESOLVED' END
                WHEN EXISTS (
                    SELECT 1 FROM json_each(e.extra) WHERE key IN (
                        'bare_call_target', 'bare_tested_by_source', 'cpp_scoped_target', 'inherited_endpoint',
                        'rescript_open_module', 'scoped_resolved', 'spring_resolved', 'temporal_resolved'
                    )
                ) THEN 'INFERRED'
                WHEN e.confidence_tier IN ('AMBIGUOUS', 'UNRESOLVED') THEN 'EXTRACTED'
                ELSE e.confidence_tier END AS tier,
           json_extract(e.extra, '$.confidence') AS override
      FROM edges e
      LEFT JOIN nodes n ON n.qualified_name =
          CASE WHEN e.kind = 'TESTED_BY' THEN e.source_qualified ELSE e.target_qualified END
     WHERE e.kind IN ('CALLS', 'REFERENCES', 'TESTED_BY')
       AND NOT (n.id IS NULL AND e.confidence_tier IS 'UNRESOLVED' AND e.confidence IS 0.2
                AND (e.kind = 'TESTED_BY' OR e.target_resolution IS 'unresolved')
                AND json_type(e.extra, '$.ambiguous_targets') IS NULL)
), scores AS (
    SELECT id, resolution, tier,
           CASE tier WHEN 'AMBIGUOUS' THEN 0.4 WHEN 'UNRESOLVED' THEN 0.2
                     ELSE coalesce(override, CASE WHEN tier = 'INFERRED' THEN 0.8 ELSE 1.0 END)
           END AS score
      FROM tiers
)
UPDATE edges AS e
   SET target_resolution = s.resolution, confidence_tier = s.tier, confidence = s.score
  FROM scores s
 WHERE e.id = s.id AND (e.target_resolution IS NOT s.resolution
       OR e.confidence_tier IS NOT s.tier OR e.confidence IS NOT s.score);
