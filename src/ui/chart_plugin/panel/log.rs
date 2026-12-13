//! Each recording owns a private channel and completion handle. A late
//! completion can never close or rename a newer recording.
use crate::tr;
use crate::ui::plugin::{Cleanup, PluginAction, ToastLevel};
use std::{
    io::{self, BufWriter, Write},
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread::{self, JoinHandle},
};

// Each recording owns a new file, even when a plugin resumes in the same session.
fn create_log(base: &std::path::Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    let mut path = base.to_owned();
    for suffix in 1u64.. {
        match std::fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let mut name = base.file_stem().ok_or(error)?.to_owned();
                name.push(format!("-{suffix}.csv"));
                path = base.with_file_name(name);
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

struct Recording {
    path: Option<PathBuf>,
    opened: Receiver<PathBuf>,
    frames: Option<SyncSender<Vec<u8>>>,
    thread: Option<JoinHandle<io::Result<()>>>,
    error: Option<String>,
}
impl Recording {
    fn start(base: PathBuf, header: Vec<u8>) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(8);
        let (notify, opened) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("chart-csv".into())
            .spawn(move || {
                let (path, file) = create_log(&base)?;
                let mut out = BufWriter::new(file);
                out.write_all(&header)?;
                out.flush()?;
                let _ = notify.send(path);
                for bytes in rx {
                    out.write_all(&bytes)?;
                    out.flush()?;
                }
                out.flush()
            })?;
        Ok(Self {
            path: None,
            opened,
            frames: Some(tx),
            thread: Some(handle),
            error: None,
        })
    }
    fn done(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
    fn finish(&mut self) -> io::Result<()> {
        self.frames.take();
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("CSV writer panicked"))??;
        }
        self.error
            .take()
            .map_or(Ok(()), |e| Err(io::Error::other(e)))
    }
}
// Normal polling only joins finished threads. Application exit also drains
// accepted frames if it happens before the next root frame.
impl Drop for Recording {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[derive(Default)]
pub(super) struct Logbook {
    active: Option<Recording>,
    closing: Vec<Recording>,
    error: Option<String>,
}
impl Logbook {
    pub fn path(&self) -> Option<&PathBuf> {
        self.active.as_ref()?.path.as_ref()
    }
    pub fn active(&self) -> bool {
        self.active.is_some()
    }
    pub fn start(&mut self, path: PathBuf, header: Vec<u8>) {
        if self.closing.len() >= 2 {
            self.error =
                Some(tr!("上次录制仍在关闭", "Previous recordings are still closing").into());
            return;
        }
        match Recording::start(path, header) {
            Ok(log) => self.active = Some(log),
            Err(e) => self.error = Some(e.to_string()),
        }
    }
    pub fn send(&mut self, bytes: Vec<u8>) {
        if let Some(log) = &mut self.active
            && let Some(tx) = &log.frames
            && let Err(e) = tx.try_send(bytes)
        {
            if matches!(e, TrySendError::Full(_)) {
                log.error = Some(
                    tr!(
                        "写盘队列已满，录制已停止",
                        "Writer queue full. Recording stopped."
                    )
                    .into(),
                );
            }
            self.seal();
        }
    }
    pub fn seal(&mut self) {
        if let Some(mut log) = self.active.take() {
            log.frames.take();
            self.closing.push(log);
        }
    }
    pub fn poll(&mut self, out: &mut Cleanup) {
        if let Some(log) = &mut self.active {
            if let Ok(path) = log.opened.try_recv() {
                out.actions.push(PluginAction::toast(
                    ToastLevel::Success,
                    tr!(
                        "开始录制 CSV，保存至 {}",
                        "Recording CSV to {}",
                        path.display()
                    ),
                ));
                log.path = Some(path);
            }
            if log.done() {
                self.seal();
            }
        }
        if let Some(e) = self.error.take() {
            report_error(out, e);
        }
        self.closing.retain_mut(|log| {
            if !log.done() {
                out.pending = true;
                return true;
            }
            match log.finish() {
                Ok(()) => out.actions.push(PluginAction::toast(
                    ToastLevel::Success,
                    tr!("CSV 已保存", "CSV saved").into(),
                )),
                Err(e) => report_error(out, e.to_string()),
            }
            false
        });
    }
}

fn report_error(out: &mut Cleanup, error: String) {
    out.failed = true;
    out.actions.push(PluginAction::toast(
        ToastLevel::Error,
        tr!(
            "CSV 录制失败，文件可能不完整。{}",
            "CSV recording failed. The file may be incomplete. {}",
            error
        ),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stalled_disk_cannot_block_sealing_or_silently_discard_a_frame() {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
        let (_notify, opened) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = thread::spawn(move || {
            wait.recv().unwrap();
            assert_eq!(rx.recv().unwrap(), vec![1]);
            assert!(rx.recv().is_err());
            Ok(())
        });
        let mut logs = Logbook {
            active: Some(Recording {
                path: None,
                opened,
                frames: Some(tx),
                thread: Some(worker),
                error: None,
            }),
            ..Default::default()
        };
        logs.send(vec![1]);
        logs.send(vec![2]);
        logs.seal();
        let mut report = Cleanup::default();
        logs.poll(&mut report);
        release.send(()).unwrap();
        assert!(!logs.active() && report.pending);
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while report.pending && std::time::Instant::now() < limit {
            thread::yield_now();
            report = Cleanup::default();
            logs.poll(&mut report);
        }
        assert!(report.failed && !report.pending);
        assert_eq!(report.actions.len(), 1);
    }
}
