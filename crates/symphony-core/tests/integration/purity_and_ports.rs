//! HEXAGON purity and port-trait contract verification for `symphony-core`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests verify architectural boundary invariants"
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use symphony_core::error::PortError;
use symphony_core::model::{ObjectFormat, Oid};
use symphony_core::ports::{
    ClockPort, GitPort, LockPort, LockRequest, TaskaliskPlanOutput, TaskaliskPlanRequest,
    TaskaliskPort, WorktreeEntry,
};

struct FixedClock;

impl ClockPort for FixedClock {
    fn now_iso_utc(&self) -> String {
        "2026-12-29T17:00:00Z".to_owned()
    }

    fn commit_date(&self) -> String {
        "1798563600 +0000".to_owned()
    }
}

struct NoopLocks;

impl LockPort for NoopLocks {
    fn with_locks<T, E>(
        &self,
        _request: &LockRequest,
        action: impl FnOnce() -> Result<T, E>,
    ) -> Result<Result<T, E>, PortError> {
        Ok(action())
    }
}

struct FakeTaskalisk;

impl TaskaliskPort for FakeTaskalisk {
    fn plan(&self, _request: &TaskaliskPlanRequest) -> Result<TaskaliskPlanOutput, PortError> {
        Ok(TaskaliskPlanOutput {
            plan_ndjson: String::new(),
            dag_json: r#"{"nodes":[],"edges":{"declared":[]}}"#.to_owned(),
            receipt_path: None,
        })
    }
}

struct InMemoryGit {
    refs: BTreeMap<String, (Oid, String)>,
}

impl GitPort for InMemoryGit {
    fn object_format(&self) -> Result<ObjectFormat, PortError> {
        Ok(ObjectFormat::Sha1)
    }

    fn ref_oid(&self, ref_name: &str) -> Result<Option<Oid>, PortError> {
        Ok(self.refs.get(ref_name).map(|(oid, _)| oid.clone()))
    }

    fn ref_read_json(&self, ref_name: &str) -> Result<String, PortError> {
        self.refs
            .get(ref_name)
            .map(|(_, body)| body.clone())
            .ok_or_else(|| PortError::NotFound {
                resource: ref_name.to_owned(),
            })
    }

    fn ref_write_json_cas(
        &self,
        ref_name: &str,
        _json_payload: &str,
        expected_old_oid: Option<&Oid>,
        _commit_msg: &str,
    ) -> Result<Oid, PortError> {
        let current = self.refs.get(ref_name).map(|(oid, _)| oid);
        if current != expected_old_oid {
            return Err(PortError::CasConflict {
                ref_name: ref_name.to_owned(),
                expected_oid: expected_old_oid.map_or_else(
                    || Oid::zero(ObjectFormat::Sha1).as_str().to_owned(),
                    |o| o.as_str().to_owned(),
                ),
            });
        }
        Oid::parse("1111111111111111111111111111111111111111").map_err(|e| {
            PortError::InvalidOutput {
                source_name: "fake".to_owned(),
                detail: e.to_string(),
            }
        })
    }

    fn ref_try_create_json_cas(
        &self,
        ref_name: &str,
        _json_payload: &str,
        _commit_msg: &str,
    ) -> Result<Option<Oid>, PortError> {
        if self.refs.contains_key(ref_name) {
            return Ok(None);
        }
        Ok(Some(
            Oid::parse("2222222222222222222222222222222222222222").expect("oid"),
        ))
    }

    fn ref_delete_cas(&self, _ref_name: &str, _expected_old_oid: &Oid) -> Result<(), PortError> {
        Ok(())
    }

    fn list_refs(&self, prefixes: &[&str]) -> Result<Vec<String>, PortError> {
        Ok(self
            .refs
            .keys()
            .filter(|k| prefixes.iter().any(|p| k.starts_with(p)))
            .cloned()
            .collect())
    }

    fn branch_exists(&self, _branch: &str) -> Result<bool, PortError> {
        Ok(false)
    }

    fn rev_parse_commit(&self, _worktree_dir: Option<&str>, _rev: &str) -> Result<Oid, PortError> {
        Ok(Oid::parse("3333333333333333333333333333333333333333").expect("oid"))
    }

    fn is_ancestor(
        &self,
        _worktree_dir: Option<&str>,
        _ancestor: &Oid,
        _descendant: &Oid,
    ) -> Result<bool, PortError> {
        Ok(true)
    }

    fn is_worktree_clean(&self, _worktree_dir: &str) -> Result<bool, PortError> {
        Ok(true)
    }

    fn list_worktrees(&self) -> Result<Vec<WorktreeEntry>, PortError> {
        Ok(Vec::new())
    }

    fn worktree_add(
        &self,
        _path: &str,
        _branch: &str,
        _create_from: Option<&str>,
    ) -> Result<(), PortError> {
        Ok(())
    }

    fn worktree_remove(&self, _path: &str, _force: bool) -> Result<(), PortError> {
        Ok(())
    }

    fn worktree_prune(&self) -> Result<(), PortError> {
        Ok(())
    }

    fn merge_no_ff(
        &self,
        _train_worktree: &str,
        _branch: &str,
        _message: &str,
    ) -> Result<Oid, PortError> {
        Ok(Oid::parse("4444444444444444444444444444444444444444").expect("oid"))
    }

    fn revert_merge_commit(
        &self,
        _train_worktree: &str,
        _merge_sha: &Oid,
    ) -> Result<Oid, PortError> {
        Ok(Oid::parse("5555555555555555555555555555555555555555").expect("oid"))
    }

    fn remote_ref_oid(&self, _remote: &str, _ref_name: &str) -> Result<Option<Oid>, PortError> {
        Ok(None)
    }

    fn remote_fetch(&self, _remote: &str, _refspec: &str, _prune: bool) -> Result<(), PortError> {
        Ok(())
    }

    fn remote_push_atomic_cas(
        &self,
        _remote: &str,
        _updates: &[(String, String, Option<Oid>)],
    ) -> Result<bool, PortError> {
        Ok(true)
    }
}

#[test]
fn hexagon_ports_compile_and_execute_with_pure_in_memory_fakes() {
    let clock = FixedClock;
    assert_eq!(clock.now_iso_utc(), "2026-12-29T17:00:00Z");
    assert_eq!(clock.commit_date(), "1798563600 +0000");

    let locks = NoopLocks;
    let locked_val = locks
        .with_locks(
            &LockRequest {
                note: "test".to_owned(),
                keys: vec!["symphony/claims/".to_owned()],
                holder: "w1".to_owned(),
                ttl_seconds: 60,
                wait_seconds: 5,
            },
            || Ok::<u32, ()>(42),
        )
        .expect("lock ok")
        .expect("inner ok");
    assert_eq!(locked_val, 42);

    let taskalisk = FakeTaskalisk;
    let out = taskalisk
        .plan(&TaskaliskPlanRequest {
            roadmap: None,
            sem_capacities: BTreeMap::new(),
        })
        .expect("plan ok");
    assert!(out.dag_json.contains("nodes"));

    let git = InMemoryGit {
        refs: BTreeMap::new(),
    };
    assert_eq!(git.object_format().expect("fmt"), ObjectFormat::Sha1);
    assert!(
        git.ref_try_create_json_cas("refs/symphony/claims/q/a/b/1", "{}", "m")
            .expect("cas")
            .is_some()
    );
}

#[test]
fn symphony_core_src_contains_zero_direct_process_or_filesystem_io() {
    // Oracle: Issue #19 acceptance criterion — zero std::process::Command or std::fs inside symphony-core/src
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src_root];
    let mut checked_files = 0usize;

    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                checked_files += 1;
                let contents = fs::read_to_string(&path).expect("read rs file");
                assert!(
                    !contents.contains("std::process"),
                    "forbidden std::process usage in {}",
                    path.display()
                );
                assert!(
                    !contents.contains("std::fs"),
                    "forbidden std::fs usage in {}",
                    path.display()
                );
            }
        }
    }

    assert!(
        checked_files >= 10,
        "expected to inspect all symphony-core/src files"
    );
}
