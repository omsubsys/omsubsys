//! Owns viewer child processes through a kill-on-close Windows Job Object.
//!
//! The viewer stays outside the job. On clean exit it stops the backends before
//! terminating any remaining children.

use crate::job_model::{ChildKind, JobAction, JobModel};
use crate::stream::ChildProcessOwner;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessId, WaitForSingleObject};
use windows::core::PCWSTR;

struct JobShared {
    handle: Option<HANDLE>,
    model: JobModel,
    children: BTreeMap<u32, OwnedHandle>,
}

impl JobShared {
    fn reap_children(&mut self) {
        self.children.retain(|pid, process| {
            // SAFETY: process is an owned handle open for synchronization.
            let exited =
                unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), 0) } == WAIT_OBJECT_0;
            if exited {
                self.model.child_exited(*pid);
            }
            !exited
        });
    }
}

// SAFETY: The raw job handle is only read or closed while holding the mutex,
// and Win32 job assignment/termination calls are thread-safe.
unsafe impl Send for JobShared {}

/// Cloneable, thread-safe handle for assigning children to the viewer's job.
///
/// Clones do not close the job handle; `JobGuard::shutdown` or process death
/// does.
#[derive(Clone)]
pub struct JobHandle {
    shared: Arc<Mutex<JobShared>>,
}

impl JobHandle {
    /// Assigns an already-open process handle to the job and records it.
    ///
    /// `process` needs `PROCESS_SET_QUOTA`, `PROCESS_TERMINATE`, query and
    /// synchronization access. The handle must stay valid during assignment.
    /// A process handle from `std::process::Child::as_raw_handle()` has these rights.
    pub fn assign_process(&self, process: HANDLE, kind: ChildKind) -> Result<(), String> {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(job) = shared.handle else {
            return Err("job is already closed".into());
        };
        shared.reap_children();
        let mut duplicate = HANDLE::default();
        // SAFETY: DuplicateHandle validates the input handle. The destination
        // is a live out pointer, and both process handles are the current process.
        unsafe {
            let current = GetCurrentProcess();
            DuplicateHandle(
                current,
                process,
                current,
                &mut duplicate,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(|error| format!("Could not track viewer child: {error}"))?;
        // SAFETY: DuplicateHandle succeeded and transferred this handle.
        let process_handle = unsafe { OwnedHandle::from_raw_handle(duplicate.0) };
        // SAFETY: The job handle is live while the mutex is held; the process
        // handle was just duplicated.
        let pid = unsafe { GetProcessId(HANDLE(process_handle.as_raw_handle())) };
        if pid == 0 {
            return Err(format!(
                "Could not identify viewer child: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: Both handles remain live while assignment is in progress.
        unsafe { AssignProcessToJobObject(job, HANDLE(process_handle.as_raw_handle())) }
            .map_err(|error| format!("AssignProcessToJobObject failed: {error}"))?;
        let _ = shared.model.register_child(pid, kind);
        shared.children.insert(pid, process_handle);
        Ok(())
    }

    /// Assigns a spawned `std::process::Child` to the job.
    ///
    /// Assign the child immediately after spawning it. If it starts suspended,
    /// resume it after assignment.
    pub fn assign_child_process(&self, child: &Child, kind: ChildKind) -> Result<(), String> {
        self.assign_process(HANDLE(child.as_raw_handle()), kind)
    }

    pub fn child_count(&self) -> usize {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.reap_children();
        shared.model.child_count()
    }
}

impl ChildProcessOwner for JobHandle {
    fn assign_child(&self, child: &Child, kind: ChildKind) -> Result<(), String> {
        self.assign_child_process(child, kind)
    }
}

/// Owns one kill-on-close Job Object and tracks its children.
pub struct JobGuard {
    shared: Arc<Mutex<JobShared>>,
}

impl JobGuard {
    /// Creates the job and enables kill-on-close. Returns an error if the job
    /// cannot be created or configured so the viewer never runs children
    /// outside its job.
    pub fn create() -> Result<Self, String> {
        // SAFETY: All pointers are either null or point to a local initialized
        // structure for the duration of the call.
        unsafe {
            let handle = CreateJobObjectW(None, PCWSTR::null())
                .map_err(|error| format!("CreateJobObjectW failed: {error}"))?;

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let result = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if let Err(error) = result {
                let _ = CloseHandle(handle);
                return Err(format!("SetInformationJobObject failed: {error}"));
            }
            Ok(Self {
                shared: Arc::new(Mutex::new(JobShared {
                    handle: Some(handle),
                    model: JobModel::new(),
                    children: BTreeMap::new(),
                })),
            })
        }
    }

    /// Returns a cloneable handle for backends to assign child processes.
    pub fn handle(&self) -> JobHandle {
        JobHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Snapshot of the job ownership model, for tests and diagnostics.
    pub fn model(&self) -> JobModel {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.reap_children();
        shared.model.clone()
    }

    /// Graceful shutdown: ask the kernel to terminate any children still in
    /// the job (backends should already have been shut down first), then
    /// close the last handle. Idempotent.
    pub fn shutdown(&mut self) -> Vec<JobAction> {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.reap_children();
        let actions = shared.model.shutdown();
        shared.children.clear();
        if let Some(handle) = shared.handle.take() {
            for action in &actions {
                match action {
                    JobAction::TerminateJob { exit_code } => {
                        // SAFETY: `handle` is a live job handle held under the
                        // mutex; terminating the job is safe after backends
                        // were stopped.
                        if let Err(error) = unsafe { TerminateJobObject(handle, *exit_code) } {
                            eprintln!("Viewer job termination failed: {error}");
                        }
                    }
                    JobAction::CloseHandle => {
                        // SAFETY: This is the last owned handle to the job.
                        if let Err(error) = unsafe { CloseHandle(handle) } {
                            eprintln!("Closing the viewer job failed: {error}");
                        }
                    }
                }
            }
        }
        actions
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_guard_configures_kill_on_close() {
        let mut guard = JobGuard::create().expect("job object");
        assert!(guard.model().is_open());
        assert!(guard.model().policy().kill_on_close);
        assert!(!guard.model().policy().assign_self);
        let handle = guard.handle();
        let actions = guard.shutdown();
        assert_eq!(actions, vec![JobAction::CloseHandle]);
        assert!(!guard.model().is_open());
        assert!(guard.shutdown().is_empty());
        // Assigning after shutdown is rejected.
        // SAFETY: Pseudo-handle query only; rejected before use because the
        // job is closed.
        let current = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
        assert!(handle.assign_process(current, ChildKind::Other).is_err());
    }
}
