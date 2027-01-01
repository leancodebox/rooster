use crate::engine::{Engine, Result};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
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
        if name.starts_with(&prefix)
            && (name.ends_with(".log.gz") || name.ends_with(".log"))
            && e.file_type()?.is_file()
        {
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
pub struct Writer {
    handle: thread::JoinHandle<io::Result<()>>,
    // Closing this end cancels a read even if a detached descendant kept stdout open.
    cancel: Option<io::PipeWriter>,
}
impl Writer {
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
    pub fn cancel(&mut self) {
        self.cancel.take();
    }
    pub fn finish(self) -> io::Result<()> {
        self.handle
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("log writer panicked")))
    }
}
fn pump(
    mut pipe: io::PipeReader,
    cancel: io::PipeReader,
    mut file: File,
    p: PathBuf,
) -> io::Result<()> {
    let mut inputs = [pipe.as_raw_fd(), cancel.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let mut written = 0;
    let mut buf = [0; 32768];
    loop {
        // Both descriptors remain owned by this thread throughout poll.
        if unsafe { libc::poll(inputs.as_mut_ptr(), inputs.len() as _, -1) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if inputs[1].revents != 0 {
            return Err(io::Error::other("log pipe still open"));
        }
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
pub fn spawn(mut cmd: Command, p: PathBuf) -> io::Result<(Child, Writer)> {
    fs::create_dir_all(p.parent().unwrap())?;
    let file = File::create_new(&p)?;
    let (reader, writer) = io::pipe()?;
    cmd.stdout(writer.try_clone()?).stderr(writer);
    let (stop, cancel) = io::pipe()?;
    let handle = thread::Builder::new().spawn(move || pump(reader, stop, file, p))?;
    Ok((
        cmd.spawn()?,
        Writer {
            handle,
            cancel: Some(cancel),
        },
    ))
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
        // A circular buffer keeps the tail even when a full archive is read.
        let mut reader = GzDecoder::new(f).take(MAX + 1);
        data.resize(65536, 0);
        let mut total = 0;
        loop {
            let n = reader.read(&mut data[total % 65536..])?;
            if n == 0 {
                break;
            }
            total += n;
            if total as u64 > MAX {
                return Err("archive too large".into());
            }
        }
        if total < data.len() {
            data.truncate(total);
        } else {
            data.rotate_left(total % 65536);
        }
        Ok(data)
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
        // Go kept the supplied root (e.g. /var on macOS). Only accept
        // aliases of that root, never follow a stored log file or subdirectory.
        let stored = Path::new(&stored);
        if p != stored
            && !(stored.ends_with(p.strip_prefix(&self.dir)?)
                && stored
                    .ancestors()
                    .nth(3)
                    .and_then(|d| d.canonicalize().ok())
                    .as_ref()
                    == Some(&self.dir))
        {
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
            if !p.is_file() {
                return Err("invalid log".into());
            }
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

#[test]
fn archive_tail_preserves_order_and_limit() {
    let path = std::env::temp_dir().join(format!("rooster-{}.gz", Uuid::new_v4()));
    let mut writer = GzEncoder::new(File::create_new(&path).unwrap(), Compression::fast());
    let data: Vec<u8> = (0..190001).map(|i| (i % 251) as u8).collect();
    writer.write_all(&data).unwrap();
    writer.finish().unwrap();
    assert_eq!(
        tail(open(&path).unwrap(), true).unwrap(),
        &data[data.len() - 65536..]
    );
    fs::remove_file(&path).unwrap();
    let mut writer = GzEncoder::new(File::create_new(&path).unwrap(), Compression::fast());
    io::copy(&mut io::repeat(0).take(32 * 1024 * 1024 + 1), &mut writer).unwrap();
    writer.finish().unwrap();
    assert!(tail(open(&path).unwrap(), true).is_err());
    fs::remove_file(path).unwrap();
}
