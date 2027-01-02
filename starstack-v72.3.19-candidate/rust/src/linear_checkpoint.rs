//! Durable metadata journal for linear-stack recovery.
//!
//! Durable transaction journal used by the linear engine's Pass A/Pass B resume path.
//! The journal binds the BandStore and registration-plan snapshots to the exact
//! phase, dimensions, input fingerprint and completed work units. The engine
//! commits a generation only after its corresponding work unit has been written.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"SFLJ0006"; // 紫色修复①: 新增剪影因子平面槽位, 旧检查点不可续用 (升级后中断任务从头跑)
const MAX_FINGERPRINT: usize = 4096;
const MAX_STORE_NAME: usize = 255;
const MAX_PLAN_NAME: usize = 255;
const MAX_WORK_UNITS: usize = 1_000_000;
// Must stay synchronized with linear.rs::accumulate_pass_a and
// apply_sigma_clip_pass_b. These dimensions are part of the checkpoint schema:
// a bitmap with a different number of units cannot safely address engine work.
pub const PASS_A_CHUNK_ROWS: i32 = 512;
pub const PASS_A_MIN_TAIL_ROWS: i32 = 128;
pub const PASS_B_BAND_ROWS: i32 = 128;
const PLANE_SLOTS: usize = 16; // 与 LAccum 字段顺序一一对应

/// LAccum 的稳定平面槽位编号。持久化格式不得依赖调用方猜测数组顺序。
pub mod plane_slot {
    pub const SUM_R: usize = 0;
    pub const SUM_G: usize = 1;
    pub const SUM_B: usize = 2;
    pub const SUM_W: usize = 3;
    pub const SUM_SQ: usize = 4;
    pub const MAX_R: usize = 5;
    pub const MAX_G: usize = 6;
    pub const MAX_B: usize = 7;
    pub const ARG: usize = 8;
    pub const MEAN_R: usize = 9;
    pub const MEAN_G: usize = 10;
    pub const MEAN_B: usize = 11;
    pub const SIGMA: usize = 12;
    pub const COVERAGE: usize = 13;
    pub const FIXED_PATTERN_FLAG: usize = 14;
    /// 紫色修复①剪影冻结因子平面 (F32, -1 = 未启用)。
    pub const SILHOUETTE: usize = 15;
}
static JOURNAL_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StackPhase {
    Planned = 0,
    PassA = 1,
    PassAFinalize = 2,
    PassB = 3,
    Complete = 4,
}

impl StackPhase {
    fn from_byte(v: u8) -> Result<Self, String> {
        match v {
            0 => Ok(Self::Planned),
            1 => Ok(Self::PassA),
            2 => Ok(Self::PassAFinalize),
            3 => Ok(Self::PassB),
            4 => Ok(Self::Complete),
            _ => Err("线性检查点阶段值非法".into()),
        }
    }
}

/// Work-unit completion is monotonic: a unit becomes true only after all of
/// its plane writes have completed and the corresponding generation has been
/// durably committed by the linear engine.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearJournal {
    pub phase: StackPhase,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    pub pass_a_done: Vec<bool>,
    pub pass_b_done: Vec<bool>,
    pub input_fingerprint: String,
    /// A single filename, never an arbitrary path. It is resolved under the
    /// task checkpoint directory by the caller.
    pub store_checkpoint_name: String,
    /// 配准计划快照文件名；与存储快照一起构成一个不可变 generation。
    pub plan_checkpoint_name: String,
    /// LAccum plane handles in fixed slot order. -1 means not allocated.
    pub plane_ids: [i32; PLANE_SLOTS],
    pub valid_frames: u32,
    pub skipped_frames: u32,
    pub clip_applied: bool,
    pub gated: bool,
    pub noise_sigma: f32,
    /// LAccum 色度校正格几何；0/0/0 表示本任务未启用色度格。
    pub chroma_gw: i32,
    pub chroma_gh: i32,
    pub chroma_cell: f64,
}

impl LinearJournal {
    pub fn validate(&self) -> Result<(), String> {
        if self.width == 0 || self.height == 0 || self.frame_count == 0 {
            return Err("线性检查点图像尺寸或帧数无效".into());
        }
        let pixels = (self.width as u64)
            .checked_mul(self.height as u64)
            .ok_or("线性检查点图像尺寸溢出")?;
        if pixels > 400_000_000 {
            return Err("线性检查点图像尺寸超过安全上限".into());
        }
        if self.valid_frames > self.frame_count
            || self.skipped_frames > self.frame_count
            || self.valid_frames.checked_add(self.skipped_frames) != Some(self.frame_count)
        {
            return Err("线性检查点帧统计不一致".into());
        }
        if self.pass_a_done.len() > MAX_WORK_UNITS || self.pass_b_done.len() > MAX_WORK_UNITS {
            return Err("线性检查点工作单元数量超限".into());
        }
        let expected_a = pass_a_work_unit_count(self.height);
        let expected_b = pass_b_work_unit_count(self.height);
        if self.input_fingerprint.is_empty()
            || self.input_fingerprint.len() > MAX_FINGERPRINT
            || self.input_fingerprint.as_bytes().contains(&0)
        {
            return Err("线性检查点输入指纹无效".into());
        }
        let name = Path::new(&self.store_checkpoint_name);
        if self.store_checkpoint_name.is_empty()
            || self.store_checkpoint_name.len() > MAX_STORE_NAME
            || name.components().count() != 1
            || name.file_name().and_then(|v| v.to_str()) != Some(self.store_checkpoint_name.as_str())
            || self.store_checkpoint_name == "."
            || self.store_checkpoint_name == ".."
        {
            return Err("线性检查点存储文件名无效".into());
        }
        let plan_name = Path::new(&self.plan_checkpoint_name);
        if self.plan_checkpoint_name.is_empty()
            || self.plan_checkpoint_name.len() > MAX_PLAN_NAME
            || plan_name.components().count() != 1
            || plan_name.file_name().and_then(|v| v.to_str()) != Some(self.plan_checkpoint_name.as_str())
            || self.plan_checkpoint_name == "."
            || self.plan_checkpoint_name == ".."
        {
            return Err("线性检查点配准计划文件名无效".into());
        }
        if !self.noise_sigma.is_finite() || self.noise_sigma < 0.0 {
            return Err("线性检查点噪声估计无效".into());
        }
        let chroma_disabled = self.chroma_gw == 0 && self.chroma_gh == 0 && self.chroma_cell == 0.0;
        if !chroma_disabled && (self.chroma_gw <= 0 || self.chroma_gh <= 0
            || self.chroma_gw > 4096 || self.chroma_gh > 4096
            || !self.chroma_cell.is_finite() || self.chroma_cell <= 0.0) {
            return Err("线性检查点色度校正格几何无效".into());
        }
        // Pass A 的四个基础累积平面必须始终存在。没有它们的快照不能
        // 被误认为可继续累积的状态；其他平面按模式可选。
        if self.phase == StackPhase::PassA
            && [plane_slot::SUM_R, plane_slot::SUM_G, plane_slot::SUM_B, plane_slot::SUM_W]
                .iter().any(|&slot| self.plane_ids[slot] < 0) {
            return Err("Pass A 检查点缺少基础累积平面".into());
        }
        if self.plane_ids.iter().any(|&id| id < -1) {
            return Err("线性检查点平面句柄无效".into());
        }
        // A live BandStore handle can identify only one logical LAccum plane.
        // Aliasing two slots would make a restored accumulator silently mix
        // channels or overwrite a different statistic.
        for (i, &id) in self.plane_ids.iter().enumerate() {
            if id >= 0 && self.plane_ids[..i].contains(&id) {
                return Err("线性检查点平面句柄发生跨槽位别名".into());
            }
        }
        match self.phase {
            StackPhase::Planned if !self.pass_a_done.is_empty() || !self.pass_b_done.is_empty() =>
                return Err("规划阶段不能包含计算工作单元游标".into()),
            StackPhase::PassA if self.pass_a_done.len() != expected_a || !self.pass_b_done.is_empty() =>
                return Err("Pass A 阶段工作单元数量或游标无效".into()),
            StackPhase::PassAFinalize if self.pass_a_done.len() != expected_a || self.pass_a_done.iter().any(|v| !*v) || !self.pass_b_done.is_empty() =>
                return Err("Pass A 结算阶段工作单元数量不符、尚未全部完成或包含错误游标".into()),
            StackPhase::PassB if self.pass_a_done.len() != expected_a || self.pass_a_done.iter().any(|v| !*v) || self.pass_b_done.len() != expected_b || self.clip_applied =>
                return Err("Pass B 阶段的 Pass A/Pass B 工作单元数量或 Sigma 状态非法".into()),
            StackPhase::Complete if self.pass_a_done.len() != expected_a || self.pass_a_done.iter().any(|v| !*v) || self.pass_b_done.iter().any(|v| !*v) || (self.clip_applied && self.pass_b_done.len() != expected_b) || (!self.clip_applied && !self.pass_b_done.is_empty()) =>
                return Err("完成阶段仍有未完成工作单元或工作单元数量不符".into()),
            _ => {}
        }
        Ok(())
    }

    /// Mark one Pass A work unit complete in memory. The caller must first
    /// finish all writes for that unit and durably publish a matching
    /// BandStore/LPlan generation, then persist this journal as the commit
    /// record. This method intentionally does not perform I/O.
    pub fn mark_pass_a_unit_done(&mut self, index: usize) -> Result<(), String> {
        if self.phase != StackPhase::PassA {
            return Err("当前检查点不处于 Pass A 阶段".into());
        }
        self.validate()?;
        let mut next = self.clone();
        let slot = next.pass_a_done.get_mut(index).ok_or("Pass A 工作单元索引越界")?;
        *slot = true;
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Enter Pass A finalization only after every region has committed.
    pub fn begin_pass_a_finalize(&mut self) -> Result<(), String> {
        if self.phase != StackPhase::PassA || self.pass_a_done.is_empty()
            || self.pass_a_done.iter().any(|done| !done) {
            return Err("Pass A 尚未全部提交，不能进入结算阶段".into());
        }
        self.validate()?;
        let mut next = self.clone();
        next.phase = StackPhase::PassAFinalize;
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Start Pass B after Pass A finalization has been durably completed.
    pub fn begin_pass_b(&mut self, band_count: usize) -> Result<(), String> {
        if self.phase != StackPhase::PassAFinalize || band_count == 0 || band_count > MAX_WORK_UNITS {
            return Err("Pass B 启动阶段或条带数量无效".into());
        }
        self.validate()?;
        let mut next = self.clone();
        next.pass_b_done = vec![false; band_count];
        next.clip_applied = false;
        next.phase = StackPhase::PassB;
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Mark one sigma-clipping band complete after its output rows have been
    /// written and included in the next immutable generation.
    pub fn mark_pass_b_unit_done(&mut self, index: usize) -> Result<(), String> {
        if self.phase != StackPhase::PassB {
            return Err("当前检查点不处于 Pass B 阶段".into());
        }
        self.validate()?;
        let mut next = self.clone();
        let slot = next.pass_b_done.get_mut(index).ok_or("Pass B 工作单元索引越界")?;
        *slot = true;
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Finish a task only when every required work unit is committed.
    pub fn mark_complete(&mut self) -> Result<(), String> {
        self.validate()?;
        let mut next = self.clone();
        if next.phase == StackPhase::PassA {
            next.begin_pass_a_finalize()?;
        }
        if next.phase == StackPhase::PassAFinalize {
            next.phase = StackPhase::Complete;
            next.clip_applied = false;
            next.validate()?;
            *self = next;
            return Ok(());
        }
        if next.phase != StackPhase::PassB || next.pass_b_done.is_empty()
            || next.pass_b_done.iter().any(|done| !*done) {
            return Err("Pass B 尚未全部提交，不能标记任务完成".into());
        }
        next.phase = StackPhase::Complete;
        next.clip_applied = true;
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Return the next uncommitted Pass A region in engine order. `None` means
    /// every region is committed; callers must still persist/verify the
    /// corresponding BandStore generation before advancing the phase.
    pub fn next_pass_a_unit(&self) -> Result<Option<usize>, String> {
        self.validate()?;
        if self.phase != StackPhase::PassA {
            return Err("当前检查点不处于 Pass A 阶段".into());
        }
        Ok(self.pass_a_done.iter().position(|done| !*done))
    }

    /// Return the next uncommitted Sigma band in engine order.
    pub fn next_pass_b_unit(&self) -> Result<Option<usize>, String> {
        self.validate()?;
        if self.phase != StackPhase::PassB {
            return Err("当前检查点不处于 Pass B 阶段".into());
        }
        Ok(self.pass_b_done.iter().position(|done| !*done))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let bytes = self.encode()?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let nonce = JOURNAL_NONCE.fetch_add(1, Ordering::Relaxed);
        let tmp: PathBuf = parent.join(format!(".linear-journal-{}-{}.part", std::process::id(), nonce));
        let result = (|| {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| e.to_string())?;
            f.write_all(&bytes).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            fs::rename(&tmp, path).map_err(|e| e.to_string())?;
            if let Ok(dir) = File::open(parent) { let _ = dir.sync_all(); }
            Ok(())
        })();
        if result.is_err() { let _ = fs::remove_file(&tmp); }
        result
    }

    pub fn load(path: &Path, expected_fingerprint: &str) -> Result<Self, String> {
        if expected_fingerprint.is_empty() || expected_fingerprint.len() > MAX_FINGERPRINT {
            return Err("期望的输入指纹无效".into());
        }
        let mut f = File::open(path).map_err(|e| e.to_string())?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        if len > 16 * 1024 * 1024 || len < 32 {
            return Err("线性检查点文件长度无效".into());
        }
        let mut bytes = Vec::with_capacity(len as usize);
        f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let journal = Self::decode(&bytes)?;
        if journal.input_fingerprint != expected_fingerprint {
            return Err("线性检查点输入指纹不匹配".into());
        }
        Ok(journal)
    }

    fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(self.phase as u8);
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.frame_count.to_le_bytes());
        out.extend_from_slice(&self.valid_frames.to_le_bytes());
        out.extend_from_slice(&self.skipped_frames.to_le_bytes());
        out.extend_from_slice(&self.noise_sigma.to_bits().to_le_bytes());
        out.push((self.clip_applied as u8) | ((self.gated as u8) << 1));
        out.extend_from_slice(&self.chroma_gw.to_le_bytes());
        out.extend_from_slice(&self.chroma_gh.to_le_bytes());
        out.extend_from_slice(&self.chroma_cell.to_bits().to_le_bytes());
        for id in self.plane_ids { out.extend_from_slice(&id.to_le_bytes()); }
        put_string(&mut out, &self.input_fingerprint)?;
        put_string(&mut out, &self.store_checkpoint_name)?;
        put_string(&mut out, &self.plan_checkpoint_name)?;
        put_bits(&mut out, &self.pass_a_done)?;
        put_bits(&mut out, &self.pass_b_done)?;
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 + 1 + 4 * 5 + 4 + 1 + 4 + 4 + 8 + PLANE_SLOTS * 4 + 4 {
            return Err("线性检查点头部不完整".into());
        }
        let payload_len = bytes.len() - 4;
        let expected = u32::from_le_bytes(bytes[payload_len..].try_into().unwrap());
        if crc32(&bytes[..payload_len]) != expected { return Err("线性检查点 CRC32 校验失败".into()); }
        let mut r = Reader { bytes: &bytes[..payload_len], at: 0 };
        if r.take(8)? != MAGIC { return Err("线性检查点版本不受支持".into()); }
        let phase = StackPhase::from_byte(r.u8()?)?;
        let width = r.u32()?;
        let height = r.u32()?;
        let frame_count = r.u32()?;
        let valid_frames = r.u32()?;
        let skipped_frames = r.u32()?;
        let noise_sigma = f32::from_bits(r.u32()?);
        let flags = r.u8()?;
        if flags & !0b11 != 0 { return Err("线性检查点标志位非法".into()); }
        let chroma_gw = r.i32()?;
        let chroma_gh = r.i32()?;
        let chroma_cell = f64::from_bits(r.u64()?);
        let mut plane_ids = [-1; PLANE_SLOTS];
        for id in &mut plane_ids { *id = r.i32()?; }
        let input_fingerprint = r.string(MAX_FINGERPRINT)?;
        let store_checkpoint_name = r.string(MAX_STORE_NAME)?;
        let plan_checkpoint_name = r.string(MAX_PLAN_NAME)?;
        let pass_a_done = r.bits()?;
        let pass_b_done = r.bits()?;
        if r.at != r.bytes.len() { return Err("线性检查点包含尾随数据".into()); }
        let journal = Self {
            phase, width, height, frame_count, valid_frames, skipped_frames,
            pass_a_done, pass_b_done, input_fingerprint, store_checkpoint_name, plan_checkpoint_name,
            plane_ids, clip_applied: flags & 1 != 0, gated: flags & 2 != 0, noise_sigma,
            chroma_gw, chroma_gh, chroma_cell,
        };
        journal.validate()?;
        Ok(journal)
    }
}

/// Canonical Pass A region geometry shared by the journal and the engine.
/// The short-tail merge is deliberately represented here once, rather than
/// being reimplemented independently in `linear.rs`.
pub(crate) fn pass_a_work_unit_ranges(height: i32) -> Result<Vec<(i32, i32)>, String> {
    if height <= 0 {
        return Err("Pass A 图像高度无效".into());
    }
    let mut ranges = Vec::new();
    let mut y = 0i32;
    while y < height {
        let y1 = y.saturating_add(PASS_A_CHUNK_ROWS).min(height);
        ranges.push((y, y1));
        y = y1;
    }
    if ranges.len() > 1 {
        let last = ranges.len() - 1;
        if ranges[last].1 - ranges[last].0 < PASS_A_MIN_TAIL_ROWS {
            let tail = ranges.pop().unwrap();
            ranges[last - 1].1 = tail.1;
        }
    }
    Ok(ranges)
}

/// Canonical Pass B output range for a zero-based band index.
pub(crate) fn pass_b_work_unit_range(index: usize, height: i32) -> Option<(i32, i32)> {
    if height <= 0 { return None; }
    let y0 = (index as u64).checked_mul(PASS_B_BAND_ROWS as u64)?;
    if y0 >= height as u64 || y0 > i32::MAX as u64 { return None; }
    let y0 = y0 as i32;
    let y1 = y0.saturating_add(PASS_B_BAND_ROWS).min(height);
    Some((y0, y1))
}

/// Number of Pass A regions produced by the canonical engine geometry.
fn pass_a_work_unit_count(height: u32) -> usize {
    if height == 0 { return 0; }
    let height = height as u64;
    let mut count = (height + PASS_A_CHUNK_ROWS as u64 - 1) / PASS_A_CHUNK_ROWS as u64;
    if count > 1 {
        let tail_rows = height - (count - 1) * PASS_A_CHUNK_ROWS as u64;
        if tail_rows < PASS_A_MIN_TAIL_ROWS as u64 { count -= 1; }
    }
    count as usize
}

/// Number of Pass B output bands (128 rows, final band may be shorter).
pub(crate) fn pass_b_work_unit_count(height: u32) -> usize {
    if height == 0 { return 0; }
    ((height as u64 + PASS_B_BAND_ROWS as u64 - 1) / PASS_B_BAND_ROWS as u64) as usize
}

#[cfg(test)]
mod work_geometry_tests {
    use super::*;

    #[test]
    fn pass_a_ranges_cover_height_once_and_match_journal_count() {
        for height in [1, 127, 128, 511, 512, 513, 639, 640, 641, 1024, 1025, 1537, 4097] {
            let ranges = pass_a_work_unit_ranges(height).unwrap();
            assert_eq!(ranges.len(), pass_a_work_unit_count(height as u32));
            assert_eq!(ranges.first().map(|range| range.0), Some(0));
            assert_eq!(ranges.last().unwrap().1, height);
            for pair in ranges.windows(2) {
                assert_eq!(pair[0].1, pair[1].0, "height={height}");
            }
            assert!(ranges.iter().all(|(y0, y1)| y0 < y1));
            if ranges.len() > 1 {
                assert!(ranges.last().unwrap().1 - ranges.last().unwrap().0 >= PASS_A_MIN_TAIL_ROWS);
            }
        }
        assert!(pass_a_work_unit_ranges(0).is_err());
        assert!(pass_a_work_unit_ranges(-1).is_err());
    }

    #[test]
    fn pass_b_ranges_cover_height_once_without_integer_overflow() {
        for height in [1, 127, 128, 129, 511, 512, 513, 1024, 1025, 4097] {
            let count = pass_b_work_unit_count(height as u32);
            let mut cursor = 0i32;
            for index in 0..count {
                let (y0, y1) = pass_b_work_unit_range(index, height).unwrap();
                assert_eq!(y0, cursor);
                assert!(y1 > y0);
                cursor = y1;
            }
            assert_eq!(cursor, height);
            assert!(pass_b_work_unit_range(count, height).is_none());
        }
        assert_eq!(pass_b_work_unit_count(0), 0);
        let huge_count = pass_b_work_unit_count(i32::MAX as u32);
        assert_eq!(pass_b_work_unit_range(huge_count - 1, i32::MAX).unwrap().1, i32::MAX);
        assert!(pass_b_work_unit_count(i32::MAX as u32) < usize::MAX);
    }
}

fn put_string(out: &mut Vec<u8>, value: &str) -> Result<(), String> {
    if value.len() > u32::MAX as usize { return Err("检查点字符串过长".into()); }
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    Ok(())
}
fn put_bits(out: &mut Vec<u8>, bits: &[bool]) -> Result<(), String> {
    if bits.len() > MAX_WORK_UNITS { return Err("检查点工作单元过多".into()); }
    out.extend_from_slice(&(bits.len() as u32).to_le_bytes());
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for (i, v) in chunk.iter().enumerate() { if *v { byte |= 1 << i; } }
        out.push(byte);
    }
    Ok(())
}
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 { crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1))); }
    }
    !crc
}
struct Reader<'a> { bytes: &'a [u8], at: usize }
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("检查点偏移溢出")?;
        if end > self.bytes.len() { return Err("线性检查点数据被截断".into()); }
        let s = &self.bytes[self.at..end]; self.at = end; Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> { Ok(self.take(1)?[0]) }
    fn u32(&mut self) -> Result<u32, String> { Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    fn i32(&mut self) -> Result<i32, String> { Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    fn u64(&mut self) -> Result<u64, String> { Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap())) }
    fn string(&mut self, max: usize) -> Result<String, String> {
        let n = self.u32()? as usize;
        if n == 0 || n > max { return Err("检查点字符串长度非法".into()); }
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "检查点字符串不是 UTF-8".into())
    }
    fn bits(&mut self) -> Result<Vec<bool>, String> {
        let n = self.u32()? as usize;
        if n > MAX_WORK_UNITS { return Err("检查点工作单元数量超限".into()); }
        let bytes = self.take((n + 7) / 8)?;
        if n % 8 != 0 && !bytes.is_empty() && (bytes[bytes.len()-1] >> (n % 8)) != 0 {
            return Err("检查点工作单元尾部位非法".into());
        }
        Ok((0..n).map(|i| bytes[i / 8] & (1 << (i % 8)) != 0).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    fn temp_dir() -> PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("sf-linear-journal-{}-{}", std::process::id(), n));
        fs::create_dir_all(&p).unwrap(); p
    }
    fn sample() -> LinearJournal {
        LinearJournal {
            phase: StackPhase::PassA, width: 3072, height: 4096, frame_count: 66,
            pass_a_done: vec![true, true, false, false, false, false, false, false], pass_b_done: vec![],
            input_fingerprint: "source-and-options-sha256".into(),
            store_checkpoint_name: "stack.bandstore".into(), plan_checkpoint_name: "stack.plans".into(), plane_ids: [0,1,2,3,4,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1],
            valid_frames: 64, skipped_frames: 2, clip_applied: false, gated: true, noise_sigma: 0.012,
            chroma_gw: 32, chroma_gh: 24, chroma_cell: 128.0,
        }
    }
    #[test]
    fn journal_round_trip_and_fingerprint_gate() {
        let dir = temp_dir(); let path = dir.join("stack.journal");
        sample().save_atomic(&path).unwrap();
        let got = LinearJournal::load(&path, "source-and-options-sha256").unwrap();
        assert_eq!(got, sample());
        assert!(LinearJournal::load(&path, "different-source").is_err());
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn journal_rejects_crc_corruption() {
        let mut bytes = sample().encode().unwrap();
        let i = bytes.len() / 2; bytes[i] ^= 0x20;
        assert!(LinearJournal::decode(&bytes).is_err());
    }
    #[test]
    fn journal_rejects_path_traversal_and_invalid_phase_cursor() {
        let mut j = sample(); j.store_checkpoint_name = "../escape".into();
        assert!(j.validate().is_err());
        let mut j = sample(); j.phase = StackPhase::PassB; j.pass_a_done = vec![true; 8]; j.pass_b_done = vec![false; 31];
        assert!(j.validate().is_err());
    }
    #[test]
    fn journal_plane_slot_count_matches_laccum_layout() {
        assert_eq!(PLANE_SLOTS, 16);
        let j = sample();
        assert_eq!(j.plane_ids.len(), 16);
        let bytes = j.encode().unwrap();
        assert_eq!(LinearJournal::decode(&bytes).unwrap(), j);
    }
    #[test]
    fn journal_rejects_empty_pass_b_cursor_when_sigma_phase_is_active() {
        let mut j = sample();
        j.phase = StackPhase::PassB;
        j.pass_a_done = vec![true; 8];
        j.pass_b_done.clear();
        assert!(j.validate().is_err());
    }
    #[test]
    fn journal_rejects_inconsistent_completed_clip_state() {
        let mut j = sample();
        j.phase = StackPhase::Complete;
        j.pass_a_done = vec![true; 8];
        j.clip_applied = true;
        j.pass_b_done = vec![true; 32];
        j.pass_b_done.pop();
        assert!(j.validate().is_err());
    }

    #[test]
    fn journal_work_unit_transitions_are_monotonic_and_bounded() {
        let mut j = sample();
        assert!(j.mark_pass_a_unit_done(9).is_err());
        j.mark_pass_a_unit_done(2).unwrap();
        assert_eq!(j.next_pass_a_unit().unwrap(), Some(3));
        for index in 3..8 { j.mark_pass_a_unit_done(index).unwrap(); }
        assert_eq!(j.next_pass_a_unit().unwrap(), None);
        assert!(j.begin_pass_a_finalize().is_ok());
        assert_eq!(j.phase, StackPhase::PassAFinalize);
        j.begin_pass_b(32).unwrap();
        assert!(j.mark_pass_b_unit_done(32).is_err());
        assert_eq!(j.next_pass_b_unit().unwrap(), Some(0));
        for index in 0..31 { j.mark_pass_b_unit_done(index).unwrap(); }
        assert_eq!(j.next_pass_b_unit().unwrap(), Some(31));
        assert!(j.mark_complete().is_err());
        j.mark_pass_b_unit_done(31).unwrap();
        assert_eq!(j.next_pass_b_unit().unwrap(), None);
        j.mark_complete().unwrap();
        assert_eq!(j.phase, StackPhase::Complete);
        assert!(j.clip_applied);
        assert!(j.validate().is_ok());
    }

    #[test]
    fn journal_rejects_cross_slot_plane_aliases() {
        let mut j = sample();
        j.plane_ids[plane_slot::MAX_R] = j.plane_ids[plane_slot::SUM_R];
        assert!(j.validate().is_err());
    }

    #[test]
    fn journal_round_trip_preserves_chroma_geometry() {
        let j = sample();
        let decoded = LinearJournal::decode(&j.encode().unwrap()).unwrap();
        assert_eq!(decoded.chroma_gw, 32);
        assert_eq!(decoded.chroma_gh, 24);
        assert_eq!(decoded.chroma_cell, 128.0);
    }
    #[test]
    fn journal_rejects_invalid_chroma_geometry_and_missing_pass_a_planes() {
        let mut j = sample();
        j.chroma_gw = 0;
        j.chroma_gh = 24;
        assert!(j.validate().is_err());
        let mut j = sample();
        j.plane_ids[plane_slot::SUM_G] = -1;
        assert!(j.validate().is_err());
    }
    #[test]
    fn journal_rejects_nonfinite_noise_and_oversized_work_units() {
        let mut j = sample(); j.noise_sigma = f32::NAN;
        assert!(j.validate().is_err());
        let mut j = sample(); j.pass_a_done = vec![false; MAX_WORK_UNITS + 1];
        assert!(j.validate().is_err());
    }
    #[test]
    fn journal_work_unit_counts_match_engine_chunk_geometry() {
        assert_eq!(pass_a_work_unit_count(1), 1);
        assert_eq!(pass_a_work_unit_count(512), 1);
        assert_eq!(pass_a_work_unit_count(513), 1); // 1-row tail merges
        assert_eq!(pass_a_work_unit_count(639), 1); // 127-row tail merges
        assert_eq!(pass_a_work_unit_count(640), 2); // 128-row tail remains
        assert_eq!(pass_a_work_unit_count(4096), 8);
        assert_eq!(pass_b_work_unit_count(4096), 32);

        let mut j = sample();
        j.pass_a_done.pop();
        assert!(j.validate().is_err());
        let mut j = sample();
        j.phase = StackPhase::PassB;
        j.pass_a_done.fill(true);
        j.pass_b_done = vec![false; 31];
        assert!(j.validate().is_err());
    }

    #[test]
    fn journal_exposes_first_uncommitted_work_unit() {
        let mut j = sample();
        assert_eq!(j.next_pass_a_unit().unwrap(), Some(2));
        for index in 2..8 { j.mark_pass_a_unit_done(index).unwrap(); }
        assert_eq!(j.next_pass_a_unit().unwrap(), None);
        j.begin_pass_a_finalize().unwrap();
        j.begin_pass_b(32).unwrap();
        j.mark_pass_b_unit_done(0).unwrap();
        j.mark_pass_b_unit_done(1).unwrap();
        assert_eq!(j.next_pass_b_unit().unwrap(), Some(2));
    }

}
