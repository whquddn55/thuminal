//! 크기로 돌려 쓰는 로그 파일. `daemon.log` 가 한도를 넘으면 `daemon.log.1` 로 바꾸고(앞의 것은 덮는다) 새로 쓴다.
//! 날짜로 나누는 appender 는 파일 이름이 날마다 바뀌어 "`logs/daemon.log` 하나를 본다" 는 약속이 깨진다.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub struct LogFile {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    max: u64,
}

impl LogFile {
    pub fn open(path: PathBuf, max: u64) -> io::Result<Self> {
        let (file, size) = append(&path)?;
        Ok(Self { path, file: Some(file), size, max })
    }

    fn roll(&mut self) -> io::Result<()> {
        // Windows 는 열어 둔 파일의 이름을 바꾸지 못한다
        self.file = None;
        let moved = std::fs::rename(&self.path, self.path.with_extension("log.1"));
        let (file, size) = append(&self.path)?;
        self.file = Some(file);
        // 이름을 바꾸지 못했으면 줄마다 다시 해 보지 않고 한도만큼 더 쓴 뒤에 해 본다
        self.size = if moved.is_ok() { size } else { 0 };
        Ok(())
    }
}

fn append(path: &Path) -> io::Result<(File, u64)> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.is_none() || (self.size > 0 && self.size + buf.len() as u64 > self.max) {
            self.roll()?;
        }
        let n = self.file.as_mut().ok_or(io::ErrorKind::NotFound)?.write(buf)?;
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |f| f.flush())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolls_by_size_and_keeps_one_old_file() {
        let d = std::env::temp_dir().join(format!("thuminald-log-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("daemon.log");
        // 이미 한도를 넘은 파일로 시작해도 첫 줄에서 돌린다
        std::fs::write(&p, "old old old\n").unwrap();
        let mut log = LogFile::open(p.clone(), 10).unwrap();
        log.write_all(b"one\n").unwrap();
        assert_eq!(std::fs::read_to_string(d.join("daemon.log.1")).unwrap(), "old old old\n");
        log.write_all(b"two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\ntwo\n");
        log.write_all(b"three\n").unwrap();
        assert_eq!(std::fs::read_to_string(d.join("daemon.log.1")).unwrap(), "one\ntwo\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "three\n");
        drop(log);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
