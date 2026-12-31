# Perfetto SQL Query Recipes (List 4 #103)

Open any IRUI Perfetto trace in [ui.perfetto.dev](https://ui.perfetto.dev) or
query it locally with `trace_processor_shell`.

## Slowest frames

```sql
SELECT name, ts / 1e6 AS start_ms, dur / 1e6 AS dur_ms
FROM slice
WHERE name IN ('irui.frame', 'irui.layout', 'irui.paint')
ORDER BY dur DESC
LIMIT 20;
```

## Layout vs paint breakdown

```sql
SELECT
  name,
  COUNT(*) AS count,
  ROUND(AVG(dur) / 1e6, 3) AS avg_ms,
  ROUND(MAX(dur) / 1e6, 3) AS max_ms
FROM slice
WHERE name LIKE 'irui.%'
GROUP BY name
ORDER BY avg_ms DESC;
```

## Idle check (ensure zero active slices during idle windows)

```sql
SELECT COUNT(*) AS frames_during_idle
FROM slice
WHERE name = 'irui.frame'
  AND ts BETWEEN :idle_start_ns AND :idle_end_ns;
```
