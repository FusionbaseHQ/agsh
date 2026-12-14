//! Read-only parent state for an interactive mixed pipeline. The same private
//! socket carries the launch frame, lazy requests and final stage statuses.
//! Never send a process handle, run code for the worker or reopen history.
use super::{
    read_background_snapshot_frame as receive, write_background_snapshot_frame as send, ShellState,
};
use agsh_store::history::{HistoryEntry, HistoryStore, DEFAULT_MAX_ENTRIES};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const HISTORY: u8 = b'H';
const JOBS: u8 = b'J';
const STATUS: u8 = b'P';
const MAX_STAGES: usize = 1024;
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(super) struct Worker {
    socket: UnixStream,
    loaded: bool,
}

impl ShellState {
    pub fn attach_pipeline(&mut self, socket: UnixStream) {
        self.history_read_fallback = false;
        self.pipeline = Some(Arc::new(Mutex::new(Worker {
            socket,
            loaded: false,
        })));
    }

    /// The socket stays live across Ctrl-Z. A backgrounded worker can request
    /// data while the parent's editor owns the terminal. Take no shell locks
    /// across socket I/O. EOF, exec or exit releases the reader thread.
    pub(crate) fn serve_pipeline(
        &self,
        mut socket: UnixStream,
    ) -> io::Result<mpsc::Receiver<Vec<i32>>> {
        let history = (!self.private).then(|| Arc::clone(&self.history));
        let jobs = Arc::clone(&self.jobs);
        let (sender, receiver) = mpsc::sync_channel(1);
        // The launch timeout is inappropriate for a job that may run for hours.
        socket.set_read_timeout(None)?;
        std::thread::Builder::new()
            .name("agsh-pipeline".into())
            .spawn(move || -> io::Result<()> {
                let mut sent_history = false;
                loop {
                    let mut tag = [0];
                    socket.read_exact(&mut tag)?;
                    match tag[0] {
                        HISTORY if !sent_history => {
                            sent_history = true;
                            let snapshot = match &history {
                                Some(store) => store
                                    .lock()
                                    .map_err(|_| io::Error::other("history unavailable"))?
                                    .snapshot(),
                                None => Default::default(),
                            };
                            let mut out = BufWriter::new(&socket);
                            for entry in snapshot.entries() {
                                send(&mut out, &serde_json::to_vec(entry)?)?;
                            }
                            send(&mut out, &[])?;
                            out.flush()?;
                        }
                        JOBS => {
                            let args: Vec<String> = serde_json::from_slice(&receive(&mut socket)?)?;
                            let rows = Self::list_table(&jobs, &args);
                            send(&mut socket, &serde_json::to_vec(&rows)?)?;
                        }
                        STATUS => {
                            let codes: Vec<i32> = serde_json::from_slice(&receive(&mut socket)?)?;
                            if codes.len() <= MAX_STAGES {
                                let _ = sender.send(codes);
                            }
                            return Ok(());
                        }
                        _ => return Err(io::Error::other("invalid pipeline request")),
                    }
                }
            })?;
        Ok(receiver)
    }

    pub(crate) fn load_pipeline_history(&self) -> io::Result<()> {
        let Some(link) = &self.pipeline else {
            return Ok(());
        };
        let mut worker = link
            .lock()
            .map_err(|_| io::Error::other("pipeline unavailable"))?;
        if self.private || worker.loaded {
            return Ok(());
        }
        worker.socket.set_read_timeout(Some(REPLY_TIMEOUT))?;
        worker.socket.write_all(&[HISTORY])?;
        // Decode one bounded record at a time, retaining the usual history
        // memory limit. A partial reply must never become visible.
        let mut reader = BufReader::new(&worker.socket);
        let mut local = HistoryStore::in_memory();
        for _ in 0..=DEFAULT_MAX_ENTRIES {
            let frame = receive(&mut reader)?;
            if frame.is_empty() {
                *self
                    .history
                    .lock()
                    .map_err(|_| io::Error::other("history unavailable"))? = local;
                worker.loaded = true;
                return Ok(());
            }
            local.push(serde_json::from_slice::<HistoryEntry>(&frame)?);
        }
        Err(io::Error::other("pipeline history limit exceeded"))
    }

    pub(crate) fn pipeline_jobs(&self, args: &[String]) -> io::Result<Option<Vec<String>>> {
        let Some(link) = &self.pipeline else {
            return Ok(None);
        };
        let mut worker = link
            .lock()
            .map_err(|_| io::Error::other("pipeline unavailable"))?;
        worker.socket.set_read_timeout(Some(REPLY_TIMEOUT))?;
        worker.socket.write_all(&[JOBS])?;
        send(&mut worker.socket, &serde_json::to_vec(args)?)?;
        Ok(Some(serde_json::from_slice(&receive(&mut worker.socket)?)?))
    }

    pub fn finish_pipeline(&self) {
        let Some(link) = &self.pipeline else { return };
        let Ok(mut worker) = link.lock() else { return };
        let codes = self
            .array("PIPESTATUS")
            .filter(|codes| codes.len() <= MAX_STAGES)
            .and_then(|codes| {
                codes
                    .iter()
                    .map(|s| s.parse::<i32>())
                    .collect::<Result<Vec<_>, _>>()
                    .ok()
            })
            .unwrap_or_default();
        if let Ok(bytes) = serde_json::to_vec(&codes) {
            let _ = worker
                .socket
                .write_all(&[STATUS])
                .and_then(|_| send(&mut worker.socket, &bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_lazy_and_loaded_only_once_across_stages() {
        let parent = ShellState::from_current_process();
        let mut worker = ShellState::from_current_process();
        let (server, client) = UnixStream::pair().unwrap();
        let statuses = parent.serve_pipeline(server).unwrap();
        worker.attach_pipeline(client);
        parent.record_history("echo before");
        assert_eq!(worker.history_len(), 0);
        worker.load_pipeline_history().unwrap();
        parent.record_history("echo later");
        let stage = worker.clone();
        stage.load_pipeline_history().unwrap();
        assert_eq!(stage.history_commands(), ["echo before"]);
        stage.clear_history();
        assert_eq!(parent.history_commands(), ["echo before", "echo later"]);
        worker.set_array("PIPESTATUS", vec!["7".into(), "0".into()], false);
        worker.finish_pipeline();
        assert_eq!(
            statuses.recv_timeout(Duration::from_secs(2)).unwrap(),
            [7, 0]
        );
    }

    #[test]
    fn interrupted_history_reply_never_exposes_partial_entries() {
        let mut worker = ShellState::from_current_process();
        let (mut server, client) = UnixStream::pair().unwrap();
        worker.attach_pipeline(client);
        send(&mut server, br#"{"command":"partial"}"#).unwrap();
        server.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(
            worker.load_pipeline_history().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(worker.history_entries_for_reading().is_empty());
    }

    #[test]
    fn cancelled_worker_releases_the_status_sender() {
        let parent = ShellState::from_current_process();
        let (server, client) = UnixStream::pair().unwrap();
        let statuses = parent.serve_pipeline(server).unwrap();
        drop(client);
        assert_eq!(
            statuses.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
