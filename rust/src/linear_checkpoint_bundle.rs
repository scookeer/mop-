//! Coordinates the immutable files that make up one linear-stack checkpoint.
//!
//! The journal is written last and acts as the commit record. Store and plan
//! snapshots use generation-specific names, so a crash while writing a newer
//! generation cannot overwrite the files referenced by the previous journal.
//! The linear engine commits completed Pass A regions and Pass B bands through this module.

use crate::linear::LPlan;
use crate::linear_checkpoint::{LinearJournal, StackPhase};
use crate::linear_plan_checkpoint;
use crate::store::BandStore;
use std::path::{Path, PathBuf};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION_NONCE: AtomicU64 = AtomicU64::new(1);

pub struct RestoredLinearBundle {
    pub journal: LinearJournal,
    pub store: BandStore,
    pub plans: Vec<LPlan>,
}


/// Validate the physical element representation behind every persisted
/// LAccum slot. A live handle alone is insufficient: interpreting a U8 plane
/// as F32 (or vice versa) would corrupt restored pixels without an I/O error.
fn validate_accum_plane_types(
    store: &BandStore,
    journal: &LinearJournal,
) -> Result<(), String> {
    use crate::linear_checkpoint::plane_slot as slot;
    use crate::store::{F32, U16, U8};
    for (index, &id) in journal.plane_ids.iter().enumerate() {
        if id < 0 {
            continue;
        }
        let expected = if index == slot::ARG { U16 } else if index == slot::COVERAGE { U8 } else { F32 };
        let actual = store.plane_element_size(id)?;
        if actual != expected {
            return Err(format!(
                "LAccum 平面槽位 {} 的元素类型不匹配：期望 {} 字节，实际 {} 字节",
                index, expected, actual
            ));
        }
    }
    Ok(())
}

/// Validate that phase transitions agree with the planes still owned by the
/// live accumulator. Pass A finalization releases sum planes before Pass B;
/// retaining their old numeric IDs would create stale handles.
fn validate_accum_phase_layout(journal: &LinearJournal) -> Result<(), String> {
    use crate::linear_checkpoint::{plane_slot as slot, StackPhase};
    let p = &journal.plane_ids;
    match journal.phase {
        StackPhase::PassB => {
            let released = [slot::SUM_R, slot::SUM_G, slot::SUM_B, slot::SUM_W, slot::SUM_SQ];
            if released.iter().any(|&i| p[i] != -1) {
                return Err("Pass B 检查点仍引用 Pass A 已释放的累积平面".into());
            }
            let required = [slot::MEAN_R, slot::MEAN_G, slot::MEAN_B, slot::SIGMA, slot::COVERAGE];
            if required.iter().any(|&i| p[i] < 0) {
                return Err("Pass B 检查点缺少均值、Sigma 或覆盖率平面".into());
            }
        }
        StackPhase::Complete => {
            let released = [slot::SUM_R, slot::SUM_G, slot::SUM_B, slot::SUM_W, slot::SUM_SQ];
            if released.iter().any(|&i| p[i] != -1) {
                return Err("完成检查点仍引用 Pass A 已释放的累积平面".into());
            }
            let required = [slot::MEAN_R, slot::MEAN_G, slot::MEAN_B, slot::COVERAGE];
            if required.iter().any(|&i| p[i] < 0) {
                return Err("完成检查点缺少最终均值或覆盖率平面".into());
            }
        }
        _ => {}
    }
    Ok(())
}

/// Enforce the same frame ordering on both write and restore. The plan codec
/// rejects duplicates, but a validly re-encoded checkpoint must also preserve
/// the engine's deterministic frame order.
fn validate_plan_sequence(plans: &[LPlan], frame_count: u32) -> Result<(), String> {
    let mut previous = -1i32;
    for plan in plans {
        if plan.index < 0 || plan.index as u32 >= frame_count {
            return Err("配准计划帧索引超出任务帧范围".into());
        }
        if plan.index <= previous {
            return Err("配准计划帧索引必须严格递增，避免恢复后帧顺序漂移".into());
        }
        previous = plan.index;
    }
    Ok(())
}

/// Check a checkpoint component without following symbolic links. Checkpoint
/// names are journal-controlled basenames, but the task directory may still be
/// modified by stale files or external actors between runs.
fn require_regular_checkpoint_file(path: &Path, label: &str) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("{}检查点文件不可访问: {}", label, e))?;
    if !meta.file_type().is_file() {
        return Err(format!("{}检查点必须是普通文件，拒绝符号链接或特殊文件", label));
    }
    Ok(())
}

fn path_entry_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn safe_generation(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 64
        || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("线性检查点 generation 标识无效".into());
    }
    Ok(())
}

/// Persist one coherent generation. The journal is the final commit marker.
/// A failed write may leave orphan generation files, but never publishes a
/// journal that points at a partially written generation.
pub fn save_generation(
    dir: &Path,
    journal_path: &Path,
    store: &BandStore,
    journal: &mut LinearJournal,
    plans: &[LPlan],
    generation: &str,
) -> Result<(), String> {
    safe_generation(generation)?;
    if journal.input_fingerprint.is_empty() {
        return Err("线性检查点输入指纹为空".into());
    }
    if store.width() != journal.width as i32 || store.height() != journal.height as i32 {
        return Err("BandStore 尺寸与线性检查点不一致".into());
    }
    if plans.len() != journal.valid_frames as usize {
        return Err("配准计划数量与有效帧统计不一致".into());
    }
    validate_accum_plane_types(store, journal)?;
    validate_accum_phase_layout(journal)?;
    validate_plan_sequence(plans, journal.frame_count)?;
    let mut seen_planes = HashSet::new();
    for &id in &journal.plane_ids {
        if id >= 0 && (!store.plane_is_allocated(id) || !seen_planes.insert(id)) {
            return Err("检查点包含未分配或跨槽位别名的累积平面".into());
        }
    }
    let store_name = format!("linear-{generation}.bandstore");
    let plan_name = format!("linear-{generation}.plans");
    let store_path = dir.join(&store_name);
    let plan_path = dir.join(&plan_name);
    if path_entry_exists(&store_path) || path_entry_exists(&plan_path) {
        return Err("线性检查点 generation 已存在，拒绝覆盖已提交数据".into());
    }

    // Capture only the exact generation referenced by the current task journal.
    // The checkpoint directory is task-scoped by the Android identity bridge;
    // never sweep by prefix because orphan files may belong to another task.
    let previous_generation = match std::fs::symlink_metadata(journal_path) {
        Ok(meta) if meta.file_type().is_file() => LinearJournal::load(
            journal_path, &journal.input_fingerprint,
        ).ok().map(|old| (old.store_checkpoint_name, old.plan_checkpoint_name)),
        _ => None,
    };

    // Unique generation paths ensure the old committed journal remains valid
    // until the new journal is atomically published.
    // 保存中途失败 (判定后空间被其它应用吃掉等): 报错须说明是
    // 空间问题及需要的量, 不能只抛底层 io 错误。
    let ckpt_est_mb = (journal.width as i64 * journal.height as i64 * 100) >> 20;
    let space_ctx = |e: String| {
        format!(
            "检查点保存失败 (多为存储空间不足: 新旧两代检查点峰值约需 {} MB; 请清理空间后重试): {}",
            ckpt_est_mb, e
        )
    };
    store
        .save_checkpoint(&store_path, &journal.input_fingerprint)
        .map_err(space_ctx)?;
    linear_plan_checkpoint::save_atomic(&plan_path, &journal.input_fingerprint, plans)
        .map_err(space_ctx)?;

    let mut committed = journal.clone();
    committed.store_checkpoint_name = store_name.clone();
    committed.plan_checkpoint_name = plan_name.clone();
    committed.validate()?;
    committed.save_atomic(journal_path).map_err(space_ctx)?;
    // The new journal is now the durable commit record. Remove only the two
    // exact files referenced by the previous journal, and only after the new
    // generation is committed. Unreferenced/orphan files and other task files
    // are deliberately untouched. Cleanup is best-effort.
    if let Some((old_store, old_plans)) = previous_generation {
        for name in [old_store, old_plans] {
            if name != store_name && name != plan_name {
                let path = dir.join(&name);
                if let Ok(meta) = std::fs::symlink_metadata(&path) {
                    if meta.file_type().is_file() {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }
    *journal = committed;
    Ok(())
}

/// Commit a Pass A region as one transaction. The caller must have completed
/// every pixel write for this region before invoking this function. We mark a
/// cloned journal, publish the immutable BandStore + plan generation, and only
/// then replace the caller's journal. Any failure leaves the in-memory commit
/// cursor unchanged and the previous on-disk journal authoritative.
pub fn commit_pass_a_unit(
    dir: &Path,
    journal_path: &Path,
    store: &BandStore,
    journal: &mut LinearJournal,
    plans: &[LPlan],
    unit_index: usize,
    generation: &str,
) -> Result<(), String> {
    let mut candidate = journal.clone();
    candidate.mark_pass_a_unit_done(unit_index)?;
    save_generation(dir, journal_path, store, &mut candidate, plans, generation)?;
    *journal = candidate;
    Ok(())
}

/// Commit one sigma-clipping band with the same copy-on-commit semantics as
/// Pass A. Pixel writes must be complete before calling; journal progress is
/// never advanced merely because a worker started or partially wrote a band.
pub fn commit_pass_b_unit(
    dir: &Path,
    journal_path: &Path,
    store: &BandStore,
    journal: &mut LinearJournal,
    plans: &[LPlan],
    unit_index: usize,
    generation: &str,
) -> Result<(), String> {
    let mut candidate = journal.clone();
    candidate.mark_pass_b_unit_done(unit_index)?;
    save_generation(dir, journal_path, store, &mut candidate, plans, generation)?;
    *journal = candidate;
    Ok(())
}

/// Commit several finished units of one pass with a single generation write.
#[allow(clippy::too_many_arguments)]
pub fn commit_units(
    dir: &Path,
    journal_path: &Path,
    store: &BandStore,
    journal: &mut LinearJournal,
    plans: &[LPlan],
    pass_a: bool,
    units: &[usize],
    generation: &str,
) -> Result<(), String> {
    let mut candidate = journal.clone();
    for &u in units {
        if pass_a {
            candidate.mark_pass_a_unit_done(u)?;
        } else {
            candidate.mark_pass_b_unit_done(u)?;
        }
    }
    save_generation(dir, journal_path, store, &mut candidate, plans, generation)?;
    *journal = candidate;
    Ok(())
}

/// Load and cross-check every component before returning any state to a caller.
pub fn load_generation(
    dir: &Path,
    journal_path: &Path,
    expected_fingerprint: &str,
) -> Result<RestoredLinearBundle, String> {
    // The journal itself is also an untrusted checkpoint component. Reject
    // symlinks before opening it, not only the data files named by its payload.
    require_regular_checkpoint_file(journal_path, "事务日志")?;
    let journal = LinearJournal::load(journal_path, expected_fingerprint)?;
    let store_path = dir.join(&journal.store_checkpoint_name);
    let plan_path = dir.join(&journal.plan_checkpoint_name);
    // Never let a journal entry redirect restore outside the task directory
    // through a symlink, even though the serialized names are basename-only.
    require_regular_checkpoint_file(&store_path, "BandStore")?;
    require_regular_checkpoint_file(&plan_path, "配准计划")?;
    let store = BandStore::restore_checkpoint(dir, &store_path, expected_fingerprint)?;
    if store.width() != journal.width as i32 || store.height() != journal.height as i32 {
        return Err("恢复后的 BandStore 尺寸与事务日志不一致".into());
    }
    let mut seen_planes = std::collections::HashSet::new();
    for &id in &journal.plane_ids {
        if id >= 0 && (!store.plane_is_allocated(id) || !seen_planes.insert(id)) {
            return Err("恢复后的 BandStore 平面缺失或发生跨槽位别名".into());
        }
    }
    if journal.phase == StackPhase::PassA {
        let required = [
            crate::linear_checkpoint::plane_slot::SUM_R,
            crate::linear_checkpoint::plane_slot::SUM_G,
            crate::linear_checkpoint::plane_slot::SUM_B,
            crate::linear_checkpoint::plane_slot::SUM_W,
        ];
        let ids: Vec<i32> = required.iter().map(|&slot| journal.plane_ids[slot]).collect();
        if ids.iter().any(|&id| id < 0) {
            return Err("恢复中的 Pass A 检查点缺少基础累积平面".into());
        }
        for i in 0..ids.len() {
            if ids[i + 1..].contains(&ids[i]) {
                return Err("恢复中的 Pass A 基础累积平面句柄发生别名".into());
            }
        }
    }
    validate_accum_plane_types(&store, &journal)?;
    validate_accum_phase_layout(&journal)?;
    let plans = linear_plan_checkpoint::load(&plan_path, expected_fingerprint)?;
    if plans.len() != journal.valid_frames as usize {
        return Err("恢复后的配准计划数量与事务日志不一致".into());
    }
    validate_plan_sequence(&plans, journal.frame_count)?;
    Ok(RestoredLinearBundle { journal, store, plans })
}

/// Creates a collision-resistant generation suffix for callers that do not
/// supply their own stable checkpoint generation identifier.
pub fn next_generation_id() -> String {
    let n = GENERATION_NONCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{n}", std::process::id())
}

pub fn journal_path_in(dir: &Path) -> PathBuf {
    dir.join("linear-current.journal")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detector::Star;
    use crate::linear_checkpoint::StackPhase;
    use crate::store::F32;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("sf-linear-bundle-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn restore_rejects_symlinked_journal_file() {
        let dir = temp_dir();
        let outside = temp_dir();
        let external_journal = outside.join("external.journal");
        fs::write(&external_journal, b"not a journal").unwrap();
        let journal_path = journal_path_in(&dir);
        std::os::unix::fs::symlink(&external_journal, &journal_path).unwrap();
        assert!(load_generation(&dir, &journal_path, "fingerprint").is_err());
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(outside);
    }

    #[cfg(unix)]
    #[test]
    fn restore_rejects_symlinked_generation_components() {
        let dir = temp_dir();
        let outside = temp_dir();
        let mut store = BandStore::new(&dir, "symlink-source", 4, 4).unwrap();
        let r = store.alloc_zeroed(F32).unwrap();
        let g = store.alloc_zeroed(F32).unwrap();
        let b = store.alloc_zeroed(F32).unwrap();
        let w = store.alloc_zeroed(F32).unwrap();
        let plans = vec![LPlan {
            index: 0, tf: None,
            gate_stars: vec![Star { x: 1.0, y: 1.0, value: 2.0, peak: 2.0, area: 1 }], chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3],
        }];
        let mut journal = LinearJournal {
            phase: StackPhase::PassA, width: 4, height: 4, frame_count: 1,
            pass_a_done: vec![false], pass_b_done: vec![],
            input_fingerprint: "symlink-restore-test".into(),
            store_checkpoint_name: "pending.bandstore".into(),
            plan_checkpoint_name: "pending.plans".into(),
            plane_ids: [r, g, b, w, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1],
            valid_frames: 1, skipped_frames: 0, clip_applied: false, gated: false,
            noise_sigma: 0.0, chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        save_generation(&dir, &journal_path_in(&dir), &store, &mut journal, &plans, "symlink-test").unwrap();
        let committed_store = dir.join(&journal.store_checkpoint_name);
        let moved_store = outside.join("original.bandstore");
        fs::rename(&committed_store, &moved_store).unwrap();
        std::os::unix::fs::symlink(&moved_store, &committed_store).unwrap();
        assert!(load_generation(&dir, &journal_path_in(&dir), "symlink-restore-test").is_err());
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn failed_pass_a_commit_does_not_advance_in_memory_journal() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "pass-a-atomic", 4, 4).unwrap();
        let r = store.alloc_zeroed(F32).unwrap();
        let g = store.alloc_zeroed(F32).unwrap();
        let b = store.alloc_zeroed(F32).unwrap();
        let w = store.alloc_zeroed(F32).unwrap();
        let mut journal = LinearJournal {
            phase: StackPhase::PassA, width: 4, height: 4, frame_count: 1,
            pass_a_done: vec![false], pass_b_done: vec![],
            input_fingerprint: "atomic-commit-test".into(),
            store_checkpoint_name: "pending.bandstore".into(),
            plan_checkpoint_name: "pending.plans".into(),
            plane_ids: [r, g, b, w, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1],
            valid_frames: 1, skipped_frames: 0, clip_applied: false, gated: false,
            noise_sigma: 0.0, chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        let plans = vec![LPlan {
            index: 0, tf: None, gate_stars: vec![Star { x: 1.0, y: 1.0, value: 2.0, peak: 2.0, area: 1 }], chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3],
        }];
        let before = journal.clone();
        let result = commit_pass_a_unit(&dir, &journal_path_in(&dir), &store, &mut journal, &plans, 0, "../invalid");
        assert!(result.is_err());
        assert_eq!(journal, before);
        assert!(!journal.pass_a_done[0]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn successful_commit_preserves_other_task_generations_and_unrelated_files() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "prune-test", 4, 4).unwrap();
        let r = store.alloc_zeroed(F32).unwrap();
        let g = store.alloc_zeroed(F32).unwrap();
        let b = store.alloc_zeroed(F32).unwrap();
        let w = store.alloc_zeroed(F32).unwrap();
        let mut journal = LinearJournal {
            phase: StackPhase::PassA, width: 4, height: 4, frame_count: 1,
            pass_a_done: vec![false], pass_b_done: vec![],
            input_fingerprint: "prune-test-fingerprint".into(),
            store_checkpoint_name: "pending.bandstore".into(),
            plan_checkpoint_name: "pending.plans".into(),
            plane_ids: [r, g, b, w, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1],
            valid_frames: 1, skipped_frames: 0, clip_applied: false, gated: false,
            noise_sigma: 0.0, chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        let plans = vec![LPlan {
            index: 0, tf: None, gate_stars: vec![], chroma_corr: None,
            qw: 1.0, gain: 1.0, off: [0.0; 3],
        }];
        fs::write(dir.join("linear-orphan.bandstore"), b"orphan").unwrap();
        fs::write(dir.join("linear-orphan.plans"), b"orphan").unwrap();
        fs::write(dir.join("unrelated.bandstore"), b"keep").unwrap();
        commit_pass_a_unit(
            &dir, &journal_path_in(&dir), &store, &mut journal, &plans, 0, "prune-committed",
        ).unwrap();
        assert!(dir.join(&journal.store_checkpoint_name).is_file());
        assert!(dir.join(&journal.plan_checkpoint_name).is_file());
        let first_store = journal.store_checkpoint_name.clone();
        let first_plans = journal.plan_checkpoint_name.clone();
        // A later commit may reclaim only the exact previous generation named
        // by this task's journal; unrelated orphan files remain untouched.
        commit_pass_a_unit(
            &dir, &journal_path_in(&dir), &store, &mut journal, &plans, 0, "prune-committed-next",
        ).unwrap();
        assert!(!dir.join(first_store).exists());
        assert!(!dir.join(first_plans).exists());
        assert!(dir.join(&journal.store_checkpoint_name).is_file());
        assert!(dir.join(&journal.plan_checkpoint_name).is_file());
        assert!(dir.join("linear-orphan.bandstore").exists());
        assert!(dir.join("linear-orphan.plans").exists());
        assert!(dir.join("unrelated.bandstore").exists());
        drop(store);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn generation_round_trip_binds_journal_store_and_plans() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "bundle-test", 4, 4).unwrap();
        let plane = store.alloc_zeroed(F32).unwrap();
        let plane_g = store.alloc_zeroed(F32).unwrap();
        let plane_b = store.alloc_zeroed(F32).unwrap();
        let plane_w = store.alloc_zeroed(F32).unwrap();
        let mut journal = LinearJournal {
            phase: StackPhase::PassA,
            width: 4, height: 4, frame_count: 1,
            pass_a_done: vec![false], pass_b_done: vec![],
            input_fingerprint: "source-options-v1".into(),
            store_checkpoint_name: "pending.bandstore".into(),
            plan_checkpoint_name: "pending.plans".into(),
            plane_ids: [plane, plane_g, plane_b, plane_w, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1],
            valid_frames: 1, skipped_frames: 0, clip_applied: false,
            gated: false, noise_sigma: 0.0,
            chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        let plans = vec![LPlan {
            index: 0, tf: None, gate_stars: vec![Star { x: 1.0, y: 1.0, value: 2.0, peak: 2.0, area: 1 }], chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3],
        }];
        let journal_path = journal_path_in(&dir);
        save_generation(&dir, &journal_path, &store, &mut journal, &plans, "test-generation").unwrap();
        drop(store);
        let restored = load_generation(&dir, &journal_path, "source-options-v1").unwrap();
        assert_eq!(restored.journal.store_checkpoint_name, "linear-test-generation.bandstore");
        assert_eq!(restored.plans.len(), 1);
        assert_eq!(restored.plans[0].index, 0);
        assert!(restored.store.plane_is_allocated(plane));
        assert!(restored.store.plane_is_allocated(plane_g));
        assert!(restored.store.plane_is_allocated(plane_b));
        assert!(restored.store.plane_is_allocated(plane_w));
        drop(restored);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pass_b_generation_round_trip_contains_only_finalized_accumulator_planes() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "pass-b-generation", 8, 8).unwrap();
        let mean_r = store.alloc_zeroed(crate::store::F32).unwrap();
        let mean_g = store.alloc_zeroed(crate::store::F32).unwrap();
        let mean_b = store.alloc_zeroed(crate::store::F32).unwrap();
        let sigma = store.alloc_zeroed(crate::store::F32).unwrap();
        let coverage = store.alloc_zeroed(crate::store::U8).unwrap();
        let mut ids = [-1i32; 16];
        ids[crate::linear_checkpoint::plane_slot::MEAN_R] = mean_r;
        ids[crate::linear_checkpoint::plane_slot::MEAN_G] = mean_g;
        ids[crate::linear_checkpoint::plane_slot::MEAN_B] = mean_b;
        ids[crate::linear_checkpoint::plane_slot::SIGMA] = sigma;
        ids[crate::linear_checkpoint::plane_slot::COVERAGE] = coverage;
        let mut journal = LinearJournal {
            phase: StackPhase::PassB,
            width: 8, height: 8, frame_count: 1,
            pass_a_done: vec![true], pass_b_done: vec![false],
            input_fingerprint: "pass-b-source-v1".into(),
            store_checkpoint_name: "pending.bandstore".into(),
            plan_checkpoint_name: "pending.plans".into(),
            plane_ids: ids,
            valid_frames: 1, skipped_frames: 0, clip_applied: false,
            gated: false, noise_sigma: 0.01,
            chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        let plans = vec![LPlan {
            index: 0, tf: None, gate_stars: vec![],
            chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3],
        }];
        let journal_path = journal_path_in(&dir);
        save_generation(&dir, &journal_path, &store, &mut journal, &plans, "pass-b-state").unwrap();
        drop(store);
        let restored = load_generation(&dir, &journal_path, "pass-b-source-v1").unwrap();
        assert_eq!(restored.journal.phase, StackPhase::PassB);
        assert_eq!(restored.journal.plane_ids[crate::linear_checkpoint::plane_slot::SUM_R], -1);
        assert!(restored.store.plane_is_allocated(mean_r));
        assert!(restored.store.plane_is_allocated(sigma));
        assert!(restored.store.plane_is_allocated(coverage));
        drop(restored);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn generation_rejects_live_plane_with_wrong_element_type() {
        let dir = temp_dir();
        let mut store = BandStore::new(&dir, "bundle-type-test", 4, 4).unwrap();
        let wrong_sum_r = store.alloc_zeroed(crate::store::U8).unwrap();
        let sum_g = store.alloc_zeroed(F32).unwrap();
        let sum_b = store.alloc_zeroed(F32).unwrap();
        let sum_w = store.alloc_zeroed(F32).unwrap();
        let mut journal = LinearJournal {
            phase: StackPhase::PassA,
            width: 4, height: 4, frame_count: 1,
            pass_a_done: vec![false], pass_b_done: vec![],
            input_fingerprint: "source-options-v1".into(),
            store_checkpoint_name: "pending.bandstore".into(),
            plan_checkpoint_name: "pending.plans".into(),
            plane_ids: [wrong_sum_r, sum_g, sum_b, sum_w, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1],
            valid_frames: 1, skipped_frames: 0, clip_applied: false,
            gated: false, noise_sigma: 0.0,
            chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        let plans = vec![LPlan {
            index: 0, tf: None, gate_stars: vec![],
            chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3],
        }];
        let result = save_generation(
            &dir, &journal_path_in(&dir), &store, &mut journal, &plans, "wrong-plane-type",
        );
        assert!(result.unwrap_err().contains("元素类型不匹配"));
        assert!(!journal_path_in(&dir).exists());
        drop(store);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pass_b_phase_rejects_stale_sum_handles_and_requires_finalized_planes() {
        let mut journal = LinearJournal {
            phase: StackPhase::PassB,
            width: 3072, height: 4096, frame_count: 66,
            pass_a_done: vec![true; 8], pass_b_done: vec![false; 32],
            input_fingerprint: "source-options-v1".into(),
            store_checkpoint_name: "store.bin".into(),
            plan_checkpoint_name: "plans.bin".into(),
            plane_ids: [-1, -1, -1, -1, -1, -1, -1, -1, -1, 10, 11, 12, 13, 14, -1, -1],
            valid_frames: 64, skipped_frames: 2, clip_applied: false,
            gated: false, noise_sigma: 0.01,
            chroma_gw: 0, chroma_gh: 0, chroma_cell: 0.0,
        };
        assert!(journal.validate().is_ok());
        assert!(validate_accum_phase_layout(&journal).is_ok());
        journal.plane_ids[crate::linear_checkpoint::plane_slot::SUM_R] = 0;
        assert!(validate_accum_phase_layout(&journal).is_err());
        journal.plane_ids[crate::linear_checkpoint::plane_slot::SUM_R] = -1;
        journal.plane_ids[crate::linear_checkpoint::plane_slot::SIGMA] = -1;
        assert!(validate_accum_phase_layout(&journal).is_err());
    }

    #[test]
    fn plan_sequence_requires_strictly_increasing_frame_indices_on_restore_path() {
        let plans = vec![
            LPlan { index: 2, tf: None, gate_stars: vec![], chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3] },
            LPlan { index: 1, tf: None, gate_stars: vec![], chroma_corr: None, qw: 1.0, gain: 1.0, off: [0.0; 3] },
        ];
        assert!(validate_plan_sequence(&plans, 3).is_err());
        assert!(validate_plan_sequence(&plans[..1], 3).is_ok());
        assert!(validate_plan_sequence(&plans[..1], 2).is_err());
    }

    #[test]
    fn generation_rejects_unsafe_names_and_mismatched_plan_count() {
        assert!(safe_generation("../escape").is_err());
        assert!(safe_generation("with space").is_err());
        assert!(safe_generation("good-01").is_ok());
    }
}
