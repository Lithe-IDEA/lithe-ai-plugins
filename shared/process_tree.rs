//! Own the CLI and its descendants. Keep the process handle independent of
//! the pipes: even a full stdin or a blocked translator must not delay stop.
use std::io;
use std::process::{Child, Command, Stdio};

pub struct Tree {
    pub child: Child,
    #[cfg(windows)]
    job: windows::Job,
}

impl Tree {
    // EOF alone is insufficient: a descendant can keep stdout open after
    // the leader exits. WNOWAIT reserves the group ID until Drop reaps it.
    pub fn exited(&mut self) -> io::Result<Option<bool>> {
        #[cfg(unix)]
        {
            // SAFETY: waitid writes to the initialized siginfo for this child;
            // the status union is read only for a reported child exit.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
                if libc::waitid(libc::P_PID, self.child.id(), &mut info, flags) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok((info.si_pid() != 0)
                    .then(|| info.si_code == libc::CLD_EXITED && info.si_status() == 0))
            }
        }
        #[cfg(windows)]
        {
            Ok(self.child.try_wait()?.map(|s| s.success()))
        }
    }

    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
            Ok(Self {
                child: command.spawn()?,
            })
        }
        #[cfg(windows)]
        {
            windows::spawn(command)
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.child.stdin.take();
        #[cfg(unix)]
        // SAFETY: this child is the leader of its own fresh process group.
        // We never reap it before signalling the group, even on stdout EOF.
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
                THREADENTRY32,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                OpenThread, ResumeThread, CREATE_NO_WINDOW, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
            },
        },
    };

    pub(super) struct Job(OwnedHandle);
    impl Job {
        pub(super) fn terminate(&self) {
            // SAFETY: the handle belongs to this job until drop.
            unsafe {
                TerminateJobObject(self.0.as_raw_handle(), 1);
            }
        }
    }

    pub(super) fn spawn(command: &mut Command) -> io::Result<Tree> {
        // SAFETY: every successful handle is adopted once. The child starts
        // suspended so it cannot spawn a descendant outside the job. Drop
        // kills the suspended child too if assignment or resumption fails.
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(OwnedHandle::from_raw_handle(raw));
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let child = command
                .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
                .spawn()?;
            let tree = Tree { child, job };
            if AssignProcessToJobObject(raw, tree.child.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let snapshot = OwnedHandle::from_raw_handle(snapshot);
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of_val(&entry) as u32;
            let mut found = Thread32First(snapshot.as_raw_handle(), &mut entry);
            while found != 0 {
                if entry.th32OwnerProcessID == tree.child.id() {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if thread.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    let thread = OwnedHandle::from_raw_handle(thread);
                    if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(tree);
                }
                found = Thread32Next(snapshot.as_raw_handle(), &mut entry);
            }
            Err(io::Error::last_os_error())
        }
    }
}
