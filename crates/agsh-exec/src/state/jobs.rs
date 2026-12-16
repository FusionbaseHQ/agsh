//! Only the interactive shell that owns the controlling terminal hands it
//! off. Keep wait state for each direct child, including exited pipeline
//! stages whose siblings are still stopped.
use super::{JobState, ShellState};
use nix::sys::signal::{SigSet, SigmaskHow, Signal as NixSignal};
use rustix::process::{getpgrp, kill_process_group, waitpid, Pid, Signal, WaitOptions};
use rustix::termios::{tcgetattr, tcgetpgrp, tcsetattr, tcsetpgrp, OptionalActions, Termios};
use std::io;
use std::process::Child;
use std::time::Duration;

#[derive(Debug)]
enum StageState {
    Running,
    Stopped(i32),
    Exited(i32),
    Signaled(i32),
}

#[derive(Debug)]
struct Stage {
    pid: Pid,
    state: StageState,
}

impl Stage {
    fn code(&self) -> i32 {
        match self.state {
            StageState::Exited(code) => code,
            StageState::Stopped(sig) | StageState::Signaled(sig) => 128 + sig,
            StageState::Running => 0,
        }
    }

    fn poll(&mut self) {
        let options = WaitOptions::UNTRACED | WaitOptions::CONTINUED | WaitOptions::NOHANG;
        while matches!(self.state, StageState::Running | StageState::Stopped(_)) {
            let status = match waitpid(Some(self.pid), options) {
                Ok(Some((_, status))) => status,
                Err(rustix::io::Errno::INTR) => continue,
                Ok(None) => return,
                Err(_) => {
                    // Unknown ownership must never lead to a second wait or signal.
                    self.state = StageState::Exited(127);
                    return;
                }
            };
            self.state = if status.continued() {
                StageState::Running
            } else if let Some(sig) = status.stopping_signal() {
                StageState::Stopped(sig)
            } else if let Some(sig) = status.terminating_signal() {
                StageState::Signaled(sig)
            } else if let Some(code) = status.exit_status() {
                StageState::Exited(code)
            } else {
                StageState::Running
            };
        }
    }
}

#[derive(Debug)]
pub struct Job {
    pub id: usize,
    pub pgid: i32,
    pub command: String,
    pub state: JobState,
    stages: Vec<Stage>,
    pipefail: bool,
    modes: Option<Termios>,
    pub reported_done: bool,
}

impl Job {
    pub(super) fn new(children: Vec<Child>, command: String, pipefail: bool) -> Self {
        let pgid = children[0].id() as i32;
        // Transfer wait ownership to Stage. Child drops only the parent's
        // remaining descriptors. No other code calls Child::wait afterwards.
        let stages = children
            .into_iter()
            .map(|child| Stage {
                pid: Pid::from_child(&child),
                state: StageState::Running,
            })
            .collect();
        Self {
            id: 0,
            pgid,
            command,
            state: JobState::Running,
            stages,
            pipefail,
            modes: None,
            reported_done: false,
        }
    }

    pub(super) fn poll(&mut self) {
        let mut running = false;
        let mut stopped = false;
        let mut code = 0;
        for stage in &mut self.stages {
            stage.poll();
            running |= matches!(stage.state, StageState::Running);
            stopped |= matches!(stage.state, StageState::Stopped(_));
            if !self.pipefail || stage.code() != 0 {
                code = stage.code();
            }
        }
        self.state = if running {
            JobState::Running
        } else if stopped {
            JobState::Stopped
        } else {
            JobState::Done(code)
        };
    }

    fn group(&self) -> Pid {
        self.stages[0].pid
    }

    fn resume(&mut self) -> io::Result<()> {
        if matches!(self.state, JobState::Done(_)) {
            return Err(io::Error::other("job has finished"));
        }
        kill_process_group(self.group(), Signal::CONT)?;
        for stage in &mut self.stages {
            if matches!(stage.state, StageState::Stopped(_)) {
                stage.state = StageState::Running;
            }
        }
        self.state = JobState::Running;
        Ok(())
    }

    fn wait(&mut self, shell: &ShellState, foreground: bool) -> io::Result<i32> {
        let mut terminal = if foreground && shell.job_control {
            Some(Terminal::handoff(self.group(), self.modes.as_ref())?)
        } else {
            None
        };
        if foreground
            && self
                .stages
                .iter()
                .any(|s| matches!(s.state, StageState::Stopped(_)))
        {
            self.resume()?;
        }
        // An eager reader can receive SIGTTIN between setpgid and tcsetpgrp.
        let mut retry_input = terminal.is_some();
        let mut partial_stop = false;
        loop {
            self.poll();
            let stopped = self.stages.iter().find_map(|s| match s.state {
                StageState::Stopped(signal) => Some(signal),
                _ => None,
            });
            if retry_input
                && matches!(
                    stopped,
                    Some(signal_hook::consts::SIGTTIN | signal_hook::consts::SIGTTOU)
                )
            {
                retry_input = false;
                self.resume()?;
                continue;
            }
            // One stage can stop itself while the others are blocked in read.
            // Give terminal-delivered group signals one poll to settle first.
            if terminal.is_some() && self.state == JobState::Running && stopped.is_some() {
                if partial_stop {
                    kill_process_group(self.group(), Signal::STOP)?;
                }
                partial_stop = true;
            } else {
                partial_stop = false;
            }
            match self.state {
                JobState::Running => {
                    if shell.interrupted() {
                        if !foreground {
                            return Ok(130);
                        }
                        let _ = kill_process_group(self.group(), Signal::INT);
                        shell.clear_interrupt();
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                JobState::Stopped => {
                    if terminal.is_some() {
                        self.modes = tcgetattr(io::stdin()).ok();
                    }
                    return Ok(self
                        .stages
                        .iter()
                        .find(|s| matches!(s.state, StageState::Stopped(_)))
                        .map_or(1, Stage::code));
                }
                JobState::Done(code) => {
                    if let Some(tty) = &mut terminal {
                        tty.keep_modes = self
                            .stages
                            .iter()
                            .all(|s| matches!(s.state, StageState::Exited(_)));
                    }
                    return Ok(code);
                }
            }
        }
    }
}

// SIGTTOU must be blocked on the calling thread only while the shell
// reclaims its terminal. Nothing is inherited by a program that we launch.
fn transfer(group: Pid) -> io::Result<()> {
    let mut mask = SigSet::empty();
    mask.add(NixSignal::SIGTTOU);
    let old = mask.thread_swap_mask(SigmaskHow::SIG_BLOCK)?;
    let result = tcsetpgrp(io::stdin(), group);
    old.thread_set_mask()?;
    Ok(result?)
}

struct Terminal {
    shell: Pid,
    modes: Termios,
    keep_modes: bool,
}

impl Terminal {
    fn handoff(group: Pid, modes: Option<&Termios>) -> io::Result<Self> {
        let shell = getpgrp();
        if tcgetpgrp(io::stdin())? != shell {
            return Err(io::Error::other("shell does not own the terminal"));
        }
        let guard = Self {
            shell,
            modes: tcgetattr(io::stdin())?,
            keep_modes: false,
        };
        if let Some(modes) = modes {
            tcsetattr(io::stdin(), OptionalActions::Now, modes)?;
        }
        transfer(group)?;
        Ok(guard)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if transfer(self.shell).is_ok() && !self.keep_modes {
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.modes);
        }
    }
}

impl ShellState {
    pub fn mark_terminal_worker(&mut self) {
        self.terminal_worker = true;
    }

    pub fn enable_job_control(&mut self) -> io::Result<()> {
        if tcgetpgrp(io::stdin()).ok() == Some(getpgrp()) {
            // Caught dispositions reset on exec. Ctrl-Z at a bare prompt
            // must never suspend the interpreter itself.
            signal_hook::flag::register(signal_hook::consts::SIGTSTP, std::sync::Arc::default())?;
            self.job_control = true;
        }
        Ok(())
    }

    /// Leaving the shell orphans stopped jobs, which the kernel then hangs up.
    pub fn has_stopped_jobs(&self) -> bool {
        self.job_control
            && self.jobs.lock().is_ok_and(|mut table| {
                table.jobs.iter_mut().any(|job| {
                    job.poll();
                    job.state == JobState::Stopped
                })
            })
    }

    pub(crate) fn controls_terminal(&self) -> bool {
        self.job_control
    }

    pub(crate) fn foreground_children(
        &self,
        children: Vec<Child>,
        command: String,
        worker_statuses: Option<std::sync::mpsc::Receiver<Vec<i32>>>,
    ) -> io::Result<(i32, Vec<i32>)> {
        let mut job = Job::new(children, command, self.pipefail());
        let result = job.wait(self, true);
        let done = matches!(job.state, JobState::Done(_));
        // A stopped worker may need the connection again after fg or bg.
        // Never block the prompt waiting for it to send its status.
        let codes = match worker_statuses {
            Some(rx) if done => rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default(),
            Some(_) => Vec::new(),
            None => job.stages.iter().map(Stage::code).collect(),
        };
        if !done {
            self.retain_job(job);
        }
        Ok((result?, codes))
    }

    fn retain_job(&self, job: Job) {
        let stopped = job.state == JobState::Stopped;
        let mut table = self.jobs.lock().expect("job table poisoned");
        let id = table.insert(job);
        if stopped {
            eprintln!("[{id}]  Stopped\t{}", table.jobs.last().unwrap().command);
        }
    }

    pub(crate) fn background_job(&self, spec: &str) -> Option<i32> {
        let mut table = self.jobs.lock().ok()?;
        for job in &mut table.jobs {
            job.poll();
        }
        table.refresh_markers();
        let id = table.resolve_spec(spec)?;
        let job = table.job_mut(id)?;
        job.poll();
        job.resume().ok()?;
        Some(0)
    }

    pub(crate) fn foreground_job(&self, spec: &str) -> Option<i32> {
        self.wait_spec(spec, true)
    }

    fn wait_spec(&self, spec: &str, foreground: bool) -> Option<i32> {
        let mut job = {
            let mut table = self.jobs.lock().ok()?;
            for job in &mut table.jobs {
                job.poll();
            }
            table.refresh_markers();
            let id = table.resolve_spec(spec)?;
            let pos = table.jobs.iter().position(|j| j.id == id)?;
            table.jobs[pos].poll();
            if foreground && matches!(table.jobs[pos].state, JobState::Done(_)) {
                return None;
            }
            let job = table.jobs.remove(pos);
            table.refresh_markers();
            job
        };
        let code = job.wait(self, foreground).unwrap_or(1);
        if !matches!(job.state, JobState::Done(_)) {
            self.retain_job(job);
        }
        Some(code)
    }

    pub fn wait_for_jobs(&self, spec: Option<&str>) -> Option<i32> {
        if let Some(spec) = spec {
            return self.wait_spec(spec, false);
        }
        let ids: Vec<_> = self.jobs.lock().ok()?.jobs.iter().map(|j| j.id).collect();
        for id in ids {
            self.wait_spec(&format!("%{id}"), false);
            if self.interrupted() {
                return Some(130);
            }
        }
        Some(0)
    }
}
