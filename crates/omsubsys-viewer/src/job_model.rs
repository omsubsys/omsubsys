//! Platform-neutral model of viewer child-process ownership.
//!
//! The Windows host owns one Job Object configured with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The viewer process itself is not put
//! in the job, so a graceful shutdown can terminate remaining children and
//! close the handle without terminating the viewer before it returns. Every
//! child (SSH, bridge, helper) is assigned explicitly by the backend seam.
//! If the viewer crashes or is killed, Windows closes the last job handle and
//! terminates every process still in the job.

use std::collections::BTreeMap;

/// Kind of child process owned by the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildKind {
    Ssh,
    Bridge,
    Other,
}

/// Ownership policy the Windows job wrapper must implement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobPolicy {
    pub kill_on_close: bool,
    pub allow_breakaway: bool,
    pub assign_self: bool,
    pub assign_children_explicitly: bool,
}

impl JobPolicy {
    /// The policy used by `omsubsys-viewer`.
    pub const VIEWER: Self = Self {
        kill_on_close: true,
        allow_breakaway: false,
        assign_self: false,
        assign_children_explicitly: true,
    };
}

/// Actions the host performs when shutting the job down gracefully.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobAction {
    /// Terminate every process still assigned to the job.
    TerminateJob { exit_code: u32 },
    /// Close the last job handle. With kill-on-close this also cleans up
    /// after a crash; on a clean shutdown it happens after `TerminateJob`.
    CloseHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobModelError {
    Closed,
}

/// Tracks which children are assigned to the viewer's job.
#[derive(Clone, Debug)]
pub struct JobModel {
    policy: JobPolicy,
    open: bool,
    children: BTreeMap<u32, ChildKind>,
}

impl Default for JobModel {
    fn default() -> Self {
        Self::new()
    }
}

impl JobModel {
    pub fn new() -> Self {
        Self {
            policy: JobPolicy::VIEWER,
            open: true,
            children: BTreeMap::new(),
        }
    }

    pub fn policy(&self) -> JobPolicy {
        self.policy
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Records a spawned child process that has been assigned to the job.
    pub fn register_child(
        &mut self,
        process_id: u32,
        kind: ChildKind,
    ) -> Result<(), JobModelError> {
        if !self.open {
            return Err(JobModelError::Closed);
        }
        self.children.insert(process_id, kind);
        Ok(())
    }

    /// Notes that a child exited on its own; returns whether it was tracked.
    pub fn child_exited(&mut self, process_id: u32) -> bool {
        self.children.remove(&process_id).is_some()
    }

    pub fn children(&self) -> impl Iterator<Item = (u32, ChildKind)> + '_ {
        self.children.iter().map(|(id, kind)| (*id, *kind))
    }

    pub fn child_count(&self) -> usize {
        self.children.len()
    }

    pub fn kind(&self, process_id: u32) -> Option<ChildKind> {
        self.children.get(&process_id).copied()
    }

    /// Graceful shutdown: terminate any children still alive, then close the
    /// job handle. Idempotent.
    pub fn shutdown(&mut self) -> Vec<JobAction> {
        if !self.open {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if !self.children.is_empty() {
            actions.push(JobAction::TerminateJob { exit_code: 1 });
        }
        actions.push(JobAction::CloseHandle);
        self.children.clear();
        self.open = false;
        actions
    }

    /// Models a viewer crash or external kill: no user code runs, the kernel
    /// closes the last job handle and terminates every assigned process.
    pub fn crash(&mut self) {
        self.children.clear();
        self.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_policy_kills_on_close_and_assigns_children_explicitly() {
        let model = JobModel::new();
        let policy = model.policy();
        assert!(policy.kill_on_close);
        assert!(!policy.allow_breakaway);
        assert!(!policy.assign_self);
        assert!(policy.assign_children_explicitly);
        assert!(model.is_open());
    }

    #[test]
    fn registering_children_tracks_each_remote_process() {
        let mut model = JobModel::new();
        assert_eq!(model.register_child(100, ChildKind::Ssh), Ok(()));
        assert_eq!(model.register_child(101, ChildKind::Bridge), Ok(()));
        assert_eq!(model.child_count(), 2);
        assert_eq!(model.kind(100), Some(ChildKind::Ssh));
        assert_eq!(model.kind(101), Some(ChildKind::Bridge));
        assert!(model.child_exited(100));
        assert!(!model.child_exited(100));
        assert_eq!(model.child_count(), 1);
    }

    #[test]
    fn graceful_shutdown_with_live_children_terminates_then_closes() {
        let mut model = JobModel::new();
        model.register_child(10, ChildKind::Ssh).expect("open");
        model.register_child(11, ChildKind::Bridge).expect("open");
        assert!(model.child_exited(10));

        let actions = model.shutdown();
        assert_eq!(
            actions,
            vec![
                JobAction::TerminateJob { exit_code: 1 },
                JobAction::CloseHandle,
            ]
        );
        assert!(!model.is_open());
        assert_eq!(model.child_count(), 0);

        // Idempotent; no new children may be added after shutdown.
        assert_eq!(model.shutdown(), Vec::new());
        assert_eq!(
            model.register_child(12, ChildKind::Other),
            Err(JobModelError::Closed)
        );
    }

    #[test]
    fn graceful_shutdown_without_children_only_closes_handle() {
        let mut model = JobModel::new();
        assert_eq!(model.shutdown(), vec![JobAction::CloseHandle]);
        assert!(!model.is_open());
    }

    #[test]
    fn crash_releases_all_children_via_kill_on_close() {
        let mut model = JobModel::new();
        model.register_child(1, ChildKind::Ssh).expect("open");
        model.register_child(2, ChildKind::Bridge).expect("open");
        model.register_child(3, ChildKind::Other).expect("open");
        model.crash();
        assert!(!model.is_open());
        assert_eq!(model.child_count(), 0);
        // No actions run on crash: the kernel closes the handle and kills
        // every process still in the job.
        assert_eq!(model.shutdown(), Vec::new());
        assert_eq!(
            model.register_child(4, ChildKind::Ssh),
            Err(JobModelError::Closed)
        );
    }

    #[test]
    fn closing_viewer_with_no_children_leaves_nothing_behind() {
        let mut model = JobModel::new();
        model.register_child(7, ChildKind::Ssh).expect("open");
        assert!(model.child_exited(7));
        assert_eq!(model.shutdown(), vec![JobAction::CloseHandle]);
        assert_eq!(model.child_count(), 0);
    }
}
