use crate::engine::{Result, Task};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};
use uuid::Uuid;

pub fn initialize(db: &mut Connection) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))?;
    let tx = db.transaction()?;
    if !tx
        .prepare("SELECT 1 FROM pragma_table_info('tasks') WHERE name='link'")?
        .exists([])?
    {
        tx.execute_batch("ALTER TABLE tasks ADD COLUMN link TEXT NOT NULL DEFAULT '';")?;
    }
    tx.execute_batch("INSERT OR IGNORE INTO schema_migrations VALUES (2,CURRENT_TIMESTAMP);")?;
    tx.commit()?;
    Ok(())
}
pub fn interrupted(db: &Connection) -> Result<()> {
    db.execute("UPDATE executions SET status='failed',finished_at=?,error='interrupted' WHERE status IN ('queued','starting','running','stopping')",[chrono::Utc::now().to_rfc3339()])?;
    Ok(())
}
pub fn tasks(db: &Connection) -> Result<BTreeMap<String, Task>> {
    let mut out = BTreeMap::new();
    let mut stmt=db.prepare("SELECT json_object('id',id,'name',name,'description',description,'link',link,'kind',kind,
 'enabled',json(iif(enabled,'true','false')),'commandMode',command_mode,'command',command,
 'arguments',json(coalesce(nullif(arguments_json,'null'),'[]')),'workingDir',working_dir,'shell',shell,
 'environment',json(coalesce(nullif(environment_json,'null'),'{}')),'schedule',schedule,'overlapPolicy',overlap_policy,
 'restartPolicy',restart_policy,'maxRetries',max_retries,'minRunSeconds',min_run_seconds,'createdAt',created_at,'updatedAt',updated_at) FROM tasks")?;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let raw = row?;
        let task: Task = serde_json::from_str(&raw)?;
        Uuid::parse_str(&task.id)?;
        Task::parse(raw.as_bytes(), Some(&task))?;
        out.insert(task.id.clone(), task);
    }
    Ok(out)
}
pub fn save(db: &Connection, t: &Task) -> Result<()> {
    db.execute("INSERT INTO tasks(id,name,description,link,kind,enabled,command_mode,command,arguments_json,working_dir,shell,environment_json,schedule,overlap_policy,restart_policy,max_retries,min_run_seconds,created_at,updated_at)
 SELECT json_extract(?1,'$.id'),json_extract(?1,'$.name'),json_extract(?1,'$.description'),json_extract(?1,'$.link'),json_extract(?1,'$.kind'),json_extract(?1,'$.enabled'),json_extract(?1,'$.commandMode'),json_extract(?1,'$.command'),json_extract(?1,'$.arguments'),json_extract(?1,'$.workingDir'),json_extract(?1,'$.shell'),json_extract(?1,'$.environment'),json_extract(?1,'$.schedule'),json_extract(?1,'$.overlapPolicy'),json_extract(?1,'$.restartPolicy'),json_extract(?1,'$.maxRetries'),json_extract(?1,'$.minRunSeconds'),json_extract(?1,'$.createdAt'),json_extract(?1,'$.updatedAt')
 ON CONFLICT(id) DO UPDATE SET name=excluded.name,description=excluded.description,link=excluded.link,enabled=excluded.enabled,command_mode=excluded.command_mode,command=excluded.command,arguments_json=excluded.arguments_json,working_dir=excluded.working_dir,shell=excluded.shell,environment_json=excluded.environment_json,schedule=excluded.schedule,overlap_policy=excluded.overlap_policy,restart_policy=excluded.restart_policy,max_retries=excluded.max_retries,min_run_seconds=excluded.min_run_seconds,updated_at=excluded.updated_at",[serde_json::to_string(t)?])?;
    Ok(())
}
pub fn record(db: &Connection, v: &Value) -> Result<()> {
    db.execute("INSERT INTO executions(id,task_id,trigger,status,pid,started_at,finished_at,exit_code,error,log_path,created_at)
 VALUES(json_extract(?1,'$.id'),json_extract(?1,'$.taskId'),json_extract(?1,'$.trigger'),json_extract(?1,'$.status'),coalesce(json_extract(?1,'$.pid'),0),json_extract(?1,'$.startedAt'),json_extract(?1,'$.finishedAt'),json_extract(?1,'$.exitCode'),coalesce(json_extract(?1,'$.error'),''),json_extract(?1,'$.logPath'),json_extract(?1,'$.createdAt'))
 ON CONFLICT(id) DO UPDATE SET status=excluded.status,finished_at=excluded.finished_at,exit_code=excluded.exit_code,error=excluded.error",[v.to_string()])?;
    Ok(())
}
pub fn history(db: &Connection, key: &str, n: i64) -> Result<Vec<Value>> {
    let mut stmt=db.prepare("SELECT json_object('id',id,'taskId',task_id,'trigger',trigger,'status',status,'pid',pid,'startedAt',started_at,'finishedAt',finished_at,'exitCode',exit_code,'error',error,'logPath',log_path,'createdAt',created_at) FROM executions WHERE task_id=? ORDER BY created_at DESC LIMIT ?")?;
    let mut rows = vec![];
    for row in stmt.query_map(params![key, n], |r| r.get::<_, String>(0))? {
        let mut v: Value = serde_json::from_str(&row?)?;
        v.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        rows.push(v);
    }
    Ok(rows)
}
pub fn restore(src: &Path, dest: &Path) -> Result<()> {
    let source = Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if source.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
        || source.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err("invalid backup".into());
    }
    tasks(&source)?;
    fs::create_dir(dest)?;
    let result = (|| -> Result<()> {
        let root = dest.canonicalize()?;
        let path = root.join("rooster.db");
        source.execute("VACUUM INTO ?", [path.to_str().ok_or("invalid path")?])?;
        let db = Connection::open(path)?;
        db.execute("UPDATE tasks SET enabled=0", [])?;
        interrupted(&db)?;
        db.execute(
            "UPDATE executions SET log_path=? || '/' || task_id || '/' || id || '.log'",
            [root.join("logs").to_str().ok_or("invalid path")?],
        )?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(dest.join("rooster.db"));
        let _ = fs::remove_dir(dest);
    }
    result
}
