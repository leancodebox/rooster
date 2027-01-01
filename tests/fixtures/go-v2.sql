-- SQLite dump from 96c86ae GET /api/backup. Only the temporary root was replaced.
-- Keep the BLOB representation of the Go JSON fields.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE schema_migrations (
  version INTEGER PRIMARY KEY,
  applied_at TEXT NOT NULL
);
INSERT INTO schema_migrations VALUES(1,'2027-01-01 16:25:00');
INSERT INTO schema_migrations VALUES(2,'2027-01-01 16:25:00');
CREATE TABLE tasks (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL CHECK (kind IN ('resident', 'scheduled')),
  enabled INTEGER NOT NULL DEFAULT 0,
  command_mode TEXT NOT NULL CHECK (command_mode IN ('shell', 'exec')),
  command TEXT NOT NULL,
  arguments_json TEXT NOT NULL DEFAULT '[]',
  working_dir TEXT NOT NULL DEFAULT '',
  shell TEXT NOT NULL DEFAULT '',
  environment_json TEXT NOT NULL DEFAULT '{}',
  schedule TEXT NOT NULL DEFAULT '',
  overlap_policy TEXT NOT NULL DEFAULT 'skip',
  restart_policy TEXT NOT NULL DEFAULT 'on_failure',
  max_retries INTEGER NOT NULL DEFAULT 3,
  min_run_seconds INTEGER NOT NULL DEFAULT 10,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
, link TEXT NOT NULL DEFAULT '');
INSERT INTO tasks VALUES('e7df41a0-0df9-4b42-9d0a-cca3b3a6f29a','历史','','resident',0,'shell','printf legacy',x'5b5d','','',x'7b2250524f4245223a22613d62227d','','skip','on_failure',3,10,'2027-01-01T16:25:00.76489Z','2027-01-01T16:25:00.76489Z','');
CREATE TABLE executions (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  trigger TEXT NOT NULL,
  status TEXT NOT NULL,
  pid INTEGER NOT NULL DEFAULT 0,
  started_at TEXT,
  finished_at TEXT,
  exit_code INTEGER,
  error TEXT NOT NULL DEFAULT '',
  log_path TEXT NOT NULL,
  created_at TEXT NOT NULL
);
INSERT INTO executions VALUES('3dd5b9dd-e119-4f01-bedb-3f5462724931','e7df41a0-0df9-4b42-9d0a-cca3b3a6f29a','manual','succeeded',40153,'2027-01-01T16:25:00.784164Z','2027-01-01T16:25:00.789258Z',0,'','__ROOT__/logs/e7df41a0-0df9-4b42-9d0a-cca3b3a6f29a/3dd5b9dd-e119-4f01-bedb-3f5462724931.log','2027-01-01T16:25:00.782529Z');
CREATE INDEX idx_executions_task_created
  ON executions(task_id, created_at DESC);
COMMIT;
