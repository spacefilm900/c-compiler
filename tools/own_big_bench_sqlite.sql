.headers on
.mode list
.separator |
-- A longer SQLite speed workload for tools/own_big_bench.py.
-- Same shape as harness/sqlite/09_random_seed.sql (fixed LCG, group-by,
-- a range filter, integrity_check) but 200,000 rows instead of 8,000, so
-- a run lasts long enough for a median of five to be meaningful. This
-- file is not part of the correctness suite.
CREATE TABLE t (i INTEGER PRIMARY KEY, x INTEGER, g INTEGER);
WITH RECURSIVE r(i, x) AS (
  SELECT 1, 123456789
  UNION ALL
  SELECT i+1, (1103515245 * x + 12345) & 2147483647 FROM r WHERE i < 200000
)
INSERT INTO t(i, x, g) SELECT i, x, x % 17 FROM r;
CREATE INDEX t_g ON t(g);
SELECT COUNT(*) AS n, MIN(x) AS xmin, MAX(x) AS xmax, SUM(x) AS xsum FROM t;
SELECT g, COUNT(*) AS n, SUM(x) AS s FROM t GROUP BY g ORDER BY g;
SELECT COUNT(*) AS over FROM t WHERE x > 1000000000;
PRAGMA integrity_check;
