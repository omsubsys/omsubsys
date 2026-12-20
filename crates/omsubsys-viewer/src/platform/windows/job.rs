//! Windows Job Object wrapper owning viewer child processes.
//!
//! `JobGuard::create` builds a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! and no breakaway. The viewer itself is not assigned to the job; backends
//! receive a cloneable `JobHandle` through `BackendContext::children` and
//! assign every spawned child process (SSH, bridge). A crash closes the last
//! job handle in the kernel and terminates those children; a clean exit calls
//! `shutdown`, which first asks backends to stop their threads and then
//! terminates anything still assigned before closing the handle.

use crate::job_model::{ChildKind, JobAction, JobModel};
use crate::stream::ChildProcessOwner;
use std::ffi::c_void;
use std::process::Child;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::GetProcessId;
use windows::core::PCWSTR;

struct JobShared {
    handle: Option<HANDLE>,
    model: JobModel,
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
    /// `process` needs `PROCESS_SET_QUOTA` and `PROCESS_TERMINATE` access.
    /// A process handle from `std::process::Child::as_raw_handle()` has it.
    pub fn assign_process(&self, process: HANDLE, kind: ChildKind) -> Result<(), String> {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(job) = shared.handle else {
            return Err("job is already closed".into());
        };
        // SAFETY: The job handle is live while the mutex is held and shutdown
        // cannot close it concurrently; `process` is a caller-owned live
        // process handle.
        unsafe {
            AssignProcessToJobObject(job, process)
                .map_err(|error| format!("AssignProcessToJobObject failed: {error}"))?;
            let pid = GetProcessId(process);
            if pid != 0 {
                let _ = shared.model.register_child(pid, kind);
            }
        }
        Ok(())
    }

    /// Assigns a spawned `std::process::Child` to the job.
    ///
    /// Windows 8+ supports nested jobs, so assignment also works when the
    /// viewer itself was launched inside another job. Spawn children
    /// immediately before calling this to keep the pre-assignment window
    /// short; OMS-11 backends may also spawn suspended and resume after
    /// assignment for a race-free start.
    pub fn assign_child_process(&self, child: &Child, kind: ChildKind) -> Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        self.assign_process(HANDLE(child.as_raw_handle()), kind)
    }

    pub fn child_count(&self) -> usize {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .model
            .child_count()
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
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .model
            .clone()
    }

    /// Graceful shutdown: ask the kernel to terminate any children still in
    /// the job (backends should already have been shut down first), then
    /// close the last handle. Idempotent.
    pub fn shutdown(&mut self) -> Vec<JobAction> {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let actions = shared.model.shutdown();
        if let Some(handle) = shared.handle.take() {
            for action in &actions {
                match action {
                    JobAction::TerminateJob { exit_code } => {
                        // SAFETY: `handle` is a live job handle held under the
                        // mutex; terminating the job is safe after backends
                        // were stopped.
                        let _ = unsafe { TerminateJobObject(handle, *exit_code) };
                    }
                    JobAction::CloseHandle => {
                        // SAFETY: This is the last owned handle to the job.
                        let _ = unsafe { CloseHandle(handle) };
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
