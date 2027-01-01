use crate::engine::{Engine, Result};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::Duration,
};
use uuid::Uuid;

fn path(root: &Path, key: &str, id: &str) -> Result<PathBuf> {
    let logs = root.join("logs");
    let dir = logs.join(Uuid::parse_str(key)?.to_string());
    if logs.is_symlink() || dir.is_symlink() {
        return Err("unsafe log directory".into());
    }
    Ok(dir.join(format!("{}.log", Uuid::parse_str(id)?)))
}
fn archives(p: &Path) -> io::Result<Vec<PathBuf>> {
    let parent = p.parent().unwrap();
    if !parent.try_exists()? {
        return Ok(vec![]);
    }
    let prefix = format!("{}-", p.file_stem().unwrap().to_string_lossy());
    let mut files = vec![];
    for entry in fs::read_dir(parent)? {
        let e = entry?;
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && name.ends_with(".log.gz") && e.file_type()?.is_file() {
            files.push(e.path())
        }
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    Ok(files)
}
fn rotate(p: &Path) -> io::Result<File> {
    let archive = p.with_extension("").with_file_name(format!(
        "{}-{}.log.gz",
        p.file_stem().unwrap().to_string_lossy(),
        chrono::Utc::now().format("%Y-%m-%dT%H-%M-%S%.9f")
    ));
    let mut gzip = GzEncoder::new(File::create_new(&archive)?, Compression::fast());
    io::copy(&mut open(p)?, &mut gzip)?;
    gzip.finish()?;
    let file = File::options()
        .write(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(p)?;
    for (i, old) in archives(p)?.into_iter().enumerate() {
        if i >= 3
            || old.metadata()?.modified()?.elapsed().unwrap_or_default()
                > Duration::from_secs(14 * 86400)
        {
            fs::remove_file(old)?
        }
    }
    Ok(file)
}
fn pump(mut pipe: io::PipeReader, mut file: File, p: PathBuf) -> io::Result<()> {
    let mut written = 0;
    let mut buf = [0; 32768];
    loop {
        let n = pipe.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        if written + n > 20 * 1024 * 1024 {
            file = rotate(&p)?;
            written = 0
        }
        file.write_all(&buf[..n])?;
        written += n;
    }
}
pub fn spawn(mut cmd: Command, p: PathBuf) -> io::Result<Child> {
    fs::create_dir_all(p.parent().unwrap())?;
    let file = File::create_new(&p)?;
    let (reader, writer) = io::pipe()?;
    cmd.stdout(writer.try_clone()?).stderr(writer);
    thread::Builder::new().spawn(move || {
        if let Err(err) = pump(reader, file, p) {
            eprintln!("log writer: {err}")
        }
    })?;
    cmd.spawn()
}
fn open(p: &Path) -> io::Result<File> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other("invalid log"));
    }
    Ok(f)
}
pub fn tail(mut f: File, gzip: bool) -> Result<Vec<u8>> {
    let mut data = vec![];
    if gzip {
        const MAX: u64 = 32 * 1024 * 1024;
        GzDecoder::new(f).take(MAX + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX {
            return Err("archive too large".into());
        }
        Ok(data.split_off(data.len().saturating_sub(65536)))
    } else {
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(65536)))?;
        f.take(65536).read_to_end(&mut data)?;
        Ok(data)
    }
}
impl Engine {
    pub fn log_path(&self, key: &str, id: &str) -> Result<PathBuf> {
        path(&self.dir, key, id)
    }
    fn managed(&self, id: &str) -> Result<PathBuf> {
        let (task, stored): (String, String) = self.db.query_row(
            "SELECT task_id,log_path FROM executions WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let p = self.log_path(&task, id)?;
        if p != Path::new(&stored) {
            return Err("external log path".into());
        }
        Ok(p)
    }
    pub fn log_files(&self, id: &str) -> Result<Vec<Value>> {
        archives(&self.managed(id)?)?.into_iter().map(|p|Ok(json!({"name":p.file_name().unwrap().to_string_lossy(),"size":p.metadata()?.len()}))).collect()
    }
    pub fn log(&self, id: &str, archive: Option<&str>) -> Result<File> {
        let mut p = self.managed(id)?;
        if let Some(name) = archive {
            p = archives(&p)?
                .into_iter()
                .find(|a| a.file_name().unwrap() == name)
                .ok_or("unknown archive")?;
        }
        Ok(open(&p)?)
    }
    pub fn cleanup(&self, id: &str, dry: bool) -> Result<(usize, u64)> {
        let p = self.managed(id)?;
        let mut files = archives(&p)?;
        if p.is_symlink() {
            return Err("unsafe log file".into());
        }
        if p.try_exists()? {
            files.push(p)
        }
        let mut bytes = 0;
        for file in &files {
            bytes += file.metadata()?.len();
            if !dry {
                fs::remove_file(file)?
            }
        }
        Ok((files.len(), bytes))
    }
    pub fn retain(&self, body: &[u8]) -> Result<Value> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Policy {
            days: Option<u32>,
            keep_per_task: Option<u32>,
            dry_run: Option<bool>,
        }
        let policy: Policy = serde_json::from_slice(body)?;
        let days = policy.days.unwrap_or(30);
        let keep = policy.keep_per_task.unwrap_or(100);
        let dry = policy.dry_run.unwrap_or(true);
        if !(1..=36500).contains(&days) || keep == 0 {
            return Err("invalid retention policy".into());
        }
        let ids=self.db.prepare("SELECT id FROM (SELECT id,status,finished_at,row_number() OVER (PARTITION BY task_id ORDER BY created_at DESC,id DESC) AS n FROM executions) WHERE n>? AND julianday(finished_at)<julianday('now')-? AND status IN ('succeeded','failed','canceled')")?.query_map([keep,days],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let (mut count, mut deleted, mut files, mut bytes) = (0, 0, 0, 0);
        let mut errors = vec![];
        for id in ids {
            match self.cleanup(&id, dry) {
                Ok((n, b)) => {
                    count += 1;
                    files += n;
                    bytes += b;
                    if !dry {
                        deleted += self.db.execute("DELETE FROM executions WHERE id=?", [id])?
                    }
                }
                Err(err) => errors.push(format!("{id}: {err}")),
            }
        }
        Ok(
            json!({"dryRun":dry,"candidates":count,"deleted":deleted,"files":files,"bytes":bytes,"errors":errors}),
        )
    }
}
