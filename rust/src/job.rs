//! 任务协议层: Java 壳 (或 CLI) 写 spec 文件 (key=value), Rust 执行后
//! 写 result 文件 (key=value)。JNI 边界只传这两个文件路径 + 进度回调,
//! 不跨界传像素数组 (蒙版预览的小图走临时文件)。

use crate::detector::{detect, DEFAULT_THRESHOLD_COEFF};
use crate::dng;
use crate::calib;
use crate::linear::{self, ArgbLinSource, DngSource, F16Source, LinOptions, LinearSource, MixedSource, FrameKind};
use crate::linear::{majority_dims, rotation_correction_deg};
use crate::pano;
use crate::skymask::{self, Model};
use crate::writers;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub type JobProg<'a> = &'a mut (dyn FnMut(i32, i32, &str) + 'a);

/// 引擎 crate 版本（单一来源: rust/Cargo.toml [package] version）。
/// 每个 job 的 result 都带 engine_crate_version 键自报，壳侧 diag/summary
/// 版本头以此为实际值，与 BuildConfig 构建预期对账（防 .so 未随源码重编）。
pub const ENGINE_CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------- base64 (标准字母表, 仅编码; 解码供 spec 内的名字) ----------

const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn b64_decode(s: &str) -> Vec<u8> {
    let mut vals = Vec::new();
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        vals.push(v);
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((*chunk.get(2).unwrap_or(&0) as u32) << 6)
            | (*chunk.get(3).unwrap_or(&0) as u32);
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    out
}

// ---------- spec / result ----------

pub struct Spec {
    pub kv: HashMap<String, String>,
    pub frames: Vec<(String, String)>, // (kind, path)
    /// 窄带分组帧 (job=sho): (group s/h/o/c, kind, path),
    /// spec 行 frame_s=fits:<path> 等。既有任务恒为空。
    pub group_frames: Vec<(String, String, String)>,
}

impl Spec {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.kv.get(k).map(|s| s.as_str())
    }
    pub fn get_i32(&self, k: &str, def: i32) -> i32 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(def)
    }
    pub fn get_f32(&self, k: &str, def: f32) -> f32 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(def)
    }
    pub fn get_bool(&self, k: &str, def: bool) -> bool {
        match self.get(k) {
            Some("1") => true,
            Some("0") => false,
            _ => def,
        }
    }
}

pub fn parse_spec(text: &str) -> Spec {
    let mut kv = HashMap::new();
    let mut frames = Vec::new();
    let mut group_frames = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("frame=") {
            if let Some((kind, path)) = rest.split_once(':') {
                frames.push((kind.to_string(), path.to_string()));
            }
            continue;
        }
        // 窄带分组帧: frame_s= / frame_h= / frame_o= / frame_c=
        if let Some(rest) = line.strip_prefix("frame_") {
            if let Some((group, rest)) = rest.split_once('=') {
                if ["s", "h", "o", "c"].contains(&group) {
                    if let Some((kind, path)) = rest.split_once(':') {
                        group_frames.push((group.to_string(), kind.to_string(), path.to_string()));
                        continue;
                    }
                }
            }
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.starts_with("calib_") || k.starts_with("excl_") || k == "image" || k == "image_raw" || k == "pano_input" {
                let e = kv.entry(k.to_string()).or_insert_with(String::new);
                if !e.is_empty() {
                    e.push('\n');
                }
                e.push_str(v);
            } else {
                kv.insert(k.to_string(), v.to_string());
            }
        }
    }
    Spec { kv, frames, group_frames }
}

pub struct JobResult {
    pub kv: Vec<(String, String)>,
}

impl JobResult {
    pub fn new() -> JobResult {
        JobResult { kv: Vec::new() }
    }
    pub fn set(&mut self, k: &str, v: &str) {
        self.kv.push((k.to_string(), v.to_string()));
    }
    pub fn set_i64(&mut self, k: &str, v: i64) {
        self.set(k, &v.to_string());
    }
    pub fn render(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.kv {
            s.push_str(k);
            s.push('=');
            s.push_str(v);
            s.push('\n');
        }
        s
    }
}

/// Parse Linux procfs memory values. VmRSS is already expressed in KiB,
/// avoiding the old assumption that every Android device uses 4 KiB pages.
fn parse_vm_rss_kb(text: &str) -> Option<i64> {
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() == Some("VmRSS:") {
            let value = fields.next()?.parse::<i64>().ok()?;
            let unit = fields.next().unwrap_or("kB");
            return if value >= 0 && (unit == "kB" || unit == "KB") { Some(value) } else { None };
        }
    }
    None
}

pub fn rss_kb() -> i64 {
    // Linux/Android reports VmRSS in KiB independent of the kernel page size.
    // Try smaps_rollup first, then status; never multiply statm pages by a
    // guessed constant (Android devices may use 16 KiB pages).
    for path in ["/proc/self/smaps_rollup", "/proc/self/status"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Some(value) = parse_vm_rss_kb(&text) {
                return value;
            }
        }
    }
    0
}

#[cfg(test)]
mod rss_tests {
    use super::parse_vm_rss_kb;

    #[test]
    fn parses_rss_in_kib_without_page_size_assumptions() {
        let proc = "Name:\ttest\nVmSize:\t100000 kB\nVmRSS:\t12345 kB\n";
        assert_eq!(parse_vm_rss_kb(proc), Some(12345));
    }

    #[test]
    fn rejects_missing_malformed_or_negative_rss() {
        assert_eq!(parse_vm_rss_kb("Name:\ttest\n"), None);
        assert_eq!(parse_vm_rss_kb("VmRSS: nope kB"), None);
        assert_eq!(parse_vm_rss_kb("VmRSS: -1 kB"), None);
        assert_eq!(parse_vm_rss_kb("VmRSS: 12 pages"), None);
    }
}

// ---------- 模型文件 ----------

pub fn write_model(path: &Path, m: &Model) -> Result<(), String> {
    let total = checked_image_pixels(m.w, m.h)?;
    if m.cell <= 0 || m.gw != (m.w - 1) / m.cell + 1 || m.gh != (m.h - 1) / m.cell + 1 {
        return Err("模型网格参数无效".into());
    }
    let grid_count = (m.gw as usize)
        .checked_mul(m.gh as usize)
        .ok_or("模型网格数量溢出")?;
    if grid_count > total || m.horizon.len() != m.w as usize || !m.median_horizon.is_finite()
        || m.horizon.iter().any(|v| !v.is_finite())
    {
        return Err("模型数据长度或数值无效".into());
    }
    if let Some(cm) = &m.cell_mask {
        if cm.len() != grid_count || cm.iter().any(|v| !v.is_finite() || !(0.0..=1.0).contains(v)) {
            return Err("模型网格蒙版长度或数值无效".into());
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"SFM1");
    let wi = |out: &mut Vec<u8>, v: i32| out.extend_from_slice(&v.to_le_bytes());
    let wf = |out: &mut Vec<u8>, v: f32| out.extend_from_slice(&v.to_le_bytes());
    wi(&mut out, m.w);
    wi(&mut out, m.h);
    out.push((if m.all_sky { 1 } else { 0 }) | (if m.boundary_fill { 2 } else { 0 }));
    wf(&mut out, m.median_horizon);
    wi(&mut out, m.cell);
    wi(&mut out, m.gw);
    wi(&mut out, m.gh);
    out.push(if m.cell_mask.is_some() { 1 } else { 0 });
    for v in &m.horizon {
        wf(&mut out, *v);
    }
    if let Some(cm) = &m.cell_mask {
        for v in cm {
            wf(&mut out, *v);
        }
    }
    std::fs::write(path, out).map_err(|e| e.to_string())
}

fn read_model_i32(data: &[u8], off: &mut usize) -> Result<i32, String> {
    let end = (*off).checked_add(4).ok_or("模型偏移溢出")?;
    let bytes = data.get(*off..end).ok_or("模型文件截断")?;
    *off = end;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_model_f32(data: &[u8], off: &mut usize) -> Result<f32, String> {
    let end = (*off).checked_add(4).ok_or("模型偏移溢出")?;
    let bytes = data.get(*off..end).ok_or("模型文件截断")?;
    *off = end;
    let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if !value.is_finite() {
        return Err("模型包含非有限浮点数".into());
    }
    Ok(value)
}

fn checked_image_pixels(w: i32, h: i32) -> Result<usize, String> {
    if w <= 0 || h <= 0 {
        return Err(format!("无效图像尺寸: {}x{}", w, h));
    }
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or("图像像素数量溢出")?;
    if pixels > i32::MAX as usize {
        return Err(format!("图像尺寸过大: {}x{}", w, h));
    }
    Ok(pixels)
}

fn read_f32_plane_file(path: &str, count: usize) -> Result<Vec<f32>, String> {
    let byte_len = count.checked_mul(4).ok_or("F32 输入长度溢出")?;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() != byte_len as u64 {
        return Err("F32 输入文件长度不匹配".into());
    }
    const CHUNK_VALUES: usize = 16 * 1024;
    let mut raw = vec![0u8; CHUNK_VALUES * 4];
    let mut out = Vec::with_capacity(count);
    let mut left = count;
    while left > 0 {
        let values = left.min(CHUNK_VALUES);
        let bytes = values * 4;
        file.read_exact(&mut raw[..bytes]).map_err(|e| e.to_string())?;
        for chunk in raw[..bytes].chunks_exact(4) {
            let value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            if !value.is_finite() {
                return Err("F32 输入包含非有限数值".into());
            }
            out.push(value);
        }
        left -= values;
    }
    Ok(out)
}

fn read_i32_plane_file(path: &str, count: usize) -> Result<Vec<i32>, String> {
    let byte_len = count.checked_mul(4).ok_or("I32 输入长度溢出")?;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() != byte_len as u64 {
        return Err("I32 输入文件长度不匹配".into());
    }
    const CHUNK_VALUES: usize = 16 * 1024;
    let mut raw = vec![0u8; CHUNK_VALUES * 4];
    let mut out = Vec::with_capacity(count);
    let mut left = count;
    while left > 0 {
        let values = left.min(CHUNK_VALUES);
        let bytes = values * 4;
        file.read_exact(&mut raw[..bytes]).map_err(|e| e.to_string())?;
        for chunk in raw[..bytes].chunks_exact(4) {
            out.push(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        left -= values;
    }
    Ok(out)
}

pub fn read_model(path: &Path) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    if data.len() < 30 || data.get(0..4) != Some(&b"SFM1"[..]) {
        return Err("模型文件损坏".into());
    }
    let mut off = 4usize;
    let w = read_model_i32(&data, &mut off)?;
    let h = read_model_i32(&data, &mut off)?;
    let total = checked_image_pixels(w, h)?;
    let all_sky_byte = *data.get(off).ok_or("模型文件截断")?;
    off += 1;
    if all_sky_byte > 3 {
        return Err("模型标志位无效".into());
    }
    let median_horizon = read_model_f32(&data, &mut off)?;
    let cell = read_model_i32(&data, &mut off)?;
    let gw = read_model_i32(&data, &mut off)?;
    let gh = read_model_i32(&data, &mut off)?;
    let has_cm_byte = *data.get(off).ok_or("模型文件截断")?;
    off += 1;
    if has_cm_byte > 1 || cell <= 0 || gw <= 0 || gh <= 0 {
        return Err("模型网格参数无效".into());
    }
    let expected_gw = (w - 1) / cell + 1;
    let expected_gh = (h - 1) / cell + 1;
    if gw != expected_gw || gh != expected_gh {
        return Err("模型网格尺寸与图像尺寸不匹配".into());
    }
    let grid_count = (gw as usize)
        .checked_mul(gh as usize)
        .ok_or("模型网格数量溢出")?;
    if grid_count > total {
        return Err("模型网格数量异常".into());
    }
    let horizon_bytes = (w as usize).checked_mul(4).ok_or("地平线数据长度溢出")?;
    let mask_bytes = if has_cm_byte == 1 {
        grid_count.checked_mul(4).ok_or("网格蒙版长度溢出")?
    } else {
        0
    };
    let expected_len = off
        .checked_add(horizon_bytes)
        .and_then(|v| v.checked_add(mask_bytes))
        .ok_or("模型文件长度溢出")?;
    if data.len() != expected_len {
        return Err("模型文件长度不匹配".into());
    }

    let mut horizon = Vec::with_capacity(w as usize);
    for _ in 0..w {
        horizon.push(read_model_f32(&data, &mut off)?);
    }
    let cell_mask = if has_cm_byte == 1 {
        let mut cm = Vec::with_capacity(grid_count);
        for _ in 0..grid_count {
            let value = read_model_f32(&data, &mut off)?;
            if !(0.0..=1.0).contains(&value) {
                return Err("模型网格蒙版数值越界".into());
            }
            cm.push(value);
        }
        Some(cm)
    } else {
        None
    };
    if !median_horizon.is_finite() {
        return Err("模型地平线中位数无效".into());
    }
    Ok(Model {
        horizon,
        all_sky: all_sky_byte & 1 == 1,
        boundary_fill: all_sky_byte & 2 == 2,
        w,
        h,
        median_horizon,
        cell_mask,
        cell,
        gw,
        gh,
    })
}

// ---------- 任务执行 ----------

pub fn run_job(spec_path: &Path, result_path: &Path, prog: JobProg) -> i32 {
    let text = match std::fs::read_to_string(spec_path) {
        Ok(t) => t,
        Err(e) => {
            let mut r = JobResult::new();
            r.set("engine_crate_version", ENGINE_CRATE_VERSION);
            r.set("ok", "0");
            r.set("engine_rc", "1");
            r.set("engine_stage", "spec_read");
            r.set("engine_stderr_truncated", "0");
            r.set("engine_stderr_tail_b64", &b64_encode(format!("无法读取任务规格: {}", e).as_bytes()));
            r.set("error_b64", &b64_encode(format!("无法读取任务规格: {}", e).as_bytes()));
            let _ = std::fs::write(result_path, r.render());
            return 1;
        }
    };
    let spec = parse_spec(&text);
    // v3.1.4-diag 诊断开关管道: spec 键 diag_no_a1 / diag_no_chroma_stack
    // / tone_deepsky 存在时为准, 翻译成引擎既有的环境开关 (§25 主机
    // 控制跑同语义, 引擎数值代码零改动)。壳 (NativeEngine) 每次 stack
    // 恒写 tone_deepsky=0/1 钉死每趟状态; diag 两键壳不写, 仅主机用。
    // 键缺省时: 主机预置的 env 保持 (env 口径 A/B 工作流), 但上一趟
    // spec 写进 env 的值必须清掉 —— 否则同进程内上一趟纯天空的
    // SF_TONE_DEEPSKY=1 会串到后续地景/手动关开关的趟次 (旧版壳
    // 关时不写键 + 此处缺省不动 env, 深空调性关不掉, 强停才恢复)。
    apply_diag_switches(&spec);
    let mut result = JobResult::new();
    result.set("engine_crate_version", ENGINE_CRATE_VERSION);
    result.set("diag_mode", diag_mode_label());
    let job = spec.get("job").unwrap_or("").to_string();
    let outcome = match job.as_str() {
        "stack" => job_stack(&spec, &mut result, prog),
        "sho" => job_sho(&spec, &mut result, prog),
        "comet" => job_comet(&spec, &mut result, prog),
        "probe" => job_probe(&spec, &mut result),
        "mask_model" => job_mask_model(&spec, &mut result),
        "mask_render" => job_mask_render(&spec, &mut result),
        "trail_toggle" => job_trails(&spec, &mut result),
        "pano" => job_pano(&spec, &mut result, prog),
        "render_preview" => job_render_preview(&spec, &mut result),
        "export_png16" => job_export(&spec, &mut result, true),
        "export_tiff16" => job_export(&spec, &mut result, false),
        "export_tiff16_float" => job_export_float(&spec, &mut result),
        "export_fits16" => job_export_fits(&spec, &mut result),
        "export_fits32" => job_export_fits32(&spec, &mut result),
        "spcc" => job_spcc(&spec, &mut result),
        _ => Err(format!("未知任务类型: {}", job)),
    };
    // 批11 六模式启动三元组恒写: start_requested=job[:mode],
    // 成功 effective 同值 reason 空; 失败 effective 空、reason 枚举
    // (insufficient_frames/too_many_frames/unknown_job/unknown_mode/
    // job_failed), 空选/单帧/未知模式不再靠 error 文本猜。
    let start_requested = if matches!(job.as_str(), "stack" | "comet" | "sho") {
        format!("{}:{}", job, spec.get_i32("mode", 0))
    } else {
        job.clone()
    };
    let frame_count = if job == "pano" {
        ["pano_input", "image", "image_raw"].iter()
            .map(|k| spec.get(k).map(|v| v.lines().filter(|l| !l.is_empty()).count()).unwrap_or(0))
            .sum::<usize>()
    } else {
        spec.frames.len()
    };
    let min_frames = match job.as_str() {
        "comet" => 3,
        "stack" | "sho" | "pano" => 2,
        _ => 0,
    };
    match outcome {
        Ok(()) => {
            if matches!(job.as_str(), "stack" | "sho" | "comet") {
                set_effective_triples(&spec, &mut result, true);
            }
            result.set("start_requested", &start_requested);
            result.set("start_effective", &start_requested);
            result.set("start_reason", "");
            result.set_i64("start_frame_count", frame_count as i64);
            result.set("ok", "1");
        }
        Err(e) => {
            if job == "comet" && e.contains("置信度过低") {
                result.set("comet_reason", "locate_low_conf");
            }
            // 失败路径也补三件套 (如 drizzle 冲突明确报错时
            // diag 仍可对账 requested/effective/reason)
            if matches!(job.as_str(), "stack" | "sho" | "comet") {
                set_effective_triples(&spec, &mut result, false);
            }
            // 全景失败三元组补齐 (批7仅成功恒写 effective/reason,
            // 空选/单帧/超限/载入失败此前缺键靠猜)
            if job == "pano" {
                if result.kv.iter().all(|(k, _)| k != "pano_requested") {
                    result.set_i64("pano_requested", frame_count as i64);
                }
                if result.kv.iter().all(|(k, _)| k != "pano_effective") {
                    result.set("pano_effective", "0");
                }
                if result.kv.iter().all(|(k, _)| k != "pano_reason") {
                    result.set("pano_reason", if frame_count < 2 {
                        "insufficient_frames"
                    } else if frame_count > 12 {
                        "too_many_frames"
                    } else {
                        "pano_failed"
                    });
                }
            }
            let known_job = matches!(job.as_str(),
                "stack" | "sho" | "comet" | "probe" | "mask_model" |
                "mask_render" | "trail_toggle" | "pano" | "render_preview" |
                "export_png16" | "export_tiff16" | "export_tiff16_float" |
                "export_fits16" | "export_fits32" | "spcc");
            let reason = if !known_job {
                "unknown_job"
            } else if matches!(job.as_str(), "stack" | "comet")
                && !(0..=3).contains(&spec.get_i32("mode", 0)) {
                "unknown_mode"
            } else if min_frames > 0 && frame_count < min_frames {
                "insufficient_frames"
            } else if job == "pano" && frame_count > 12 {
                "too_many_frames"
            } else {
                "job_failed"
            };
            result.set("start_requested", &start_requested);
            result.set("start_effective", "");
            result.set("start_reason", reason);
            result.set_i64("start_frame_count", frame_count as i64);
            result.set("ok", "0");
            // 失败明示: rc/阶段/stderr 尾部恒写 (成功路径不写)。
            // 引擎进程内无 stderr 通道, 尾部以错误原文充当并截断明示。
            result.set("engine_rc", "1");
            result.set("engine_stage", &job);
            let tail: String = e.chars().rev().take(2000).collect::<String>()
                .chars().rev().collect();
            result.set("engine_stderr_truncated",
                if e.chars().count() > 2000 { "1" } else { "0" });
            result.set("engine_stderr_tail_b64", &b64_encode(tail.as_bytes()));
            result.set("error_b64", &b64_encode(e.as_bytes()));
        }
    }
    result.set_i64("rss_kb", rss_kb());
    let _ = std::fs::write(result_path, result.render());
    if result.kv.iter().any(|(k, v)| k == "ok" && v == "1") {
        0
    } else {
        1
    }
}


/// 静默失效防线 (v73 副本): stack 类任务出口统一补恒写三件套
/// <feature>_requested/_effective/_reason。已有键不覆盖
/// (spcc/hdr/calib/detect/reject 的 requested/effective 由
/// finish_linear/set_calib_diag 写), 只补缺口: reason 枚举、
/// drizzle/meteor/detect 三件套、tiff 非 TIFF 路径、video
/// 计数恒写 (缺席不再表 0)。不改任何像素路径。
fn set_effective_triples(spec: &Spec, result: &mut JobResult, job_ok: bool) {
    fn get(result: &JobResult, k: &str) -> Option<String> {
        result.kv.iter().rev().find(|(kk, _)| kk == k).map(|(_, v)| v.clone())
    }
    fn set_if_absent(result: &mut JobResult, k: &str, v: &str) {
        if get(result, k).is_none() {
            result.set(k, v);
        }
    }
    let b = |v: bool| if v { "1" } else { "0" };
    // SPCC reason
    {
        // 失败路径 finish_linear 未跑时 result 无 spcc 键:
        // requested 回读 spec (与 opt 解析同口径), 不写死 0
        // 静默丢失请求 (批3反例)。
        let req = get(result, "spcc_requested").unwrap_or_else(||
            b(spec.get_bool("spcc_requested", false) || spec.get_bool("spcc", false)).into());
        let eff = get(result, "spcc_effective").unwrap_or_else(|| "0".into());
        set_if_absent(result, "spcc_requested", &req);
        set_if_absent(result, "spcc_effective", &eff);
        let reason = if req == "1" && eff != "1" {
            get(result, "spcc_unavailable_reason")
                .filter(|v| !v.is_empty())
                .or_else(|| spec.get("spcc_unavailable").map(|v| v.to_string()))
                .filter(|v| !v.is_empty())
                // 批13: 任务早期失败未跑到 SPCC 时明示 not_run,
                // 不误报 not_solved (解算根本没发生)
                .unwrap_or_else(|| if job_ok { "not_solved".into() } else { "not_run".into() })
        } else {
            String::new()
        };
        // unavailable_reason 恒写 (关/成功写空), 缺席不再表未请求
        set_if_absent(result, "spcc_unavailable_reason", &reason);
        result.set("spcc_reason", &reason);
    }
    // HDR reason
    {
        let req = get(result, "hdr_requested").unwrap_or_else(|| b(spec.get_bool("hdr", false)).into());
        let eff = get(result, "hdr_effective").unwrap_or_else(|| "0".into());
        set_if_absent(result, "hdr_requested", &req);
        set_if_absent(result, "hdr_effective", &eff);
        // 批13: 任务早期失败未跑到 HDR 分组时明示 not_run,
        // 不硬编码误报 no_bracket (包围与否根本未判定)
        result.set("hdr_reason", if req == "1" && eff != "1" {
            if job_ok { "no_bracket" } else { "not_run" }
        } else { "" });
        set_if_absent(result, "hdr_groups_b64", "");
    }
    // 校准 reason (requested/effective 已恒写路径口径)
    {
        // 批13: 失败路径 set_calib_diag 未跑时帧计数键缺席,
        // 按 spec 校准帧清单回填恒写, 不靠缺席猜 0 (选了帧
        // 却早期失败时旧口径误报 no_frames)
        let spec_counts = [
            calib_list(spec, "calib_dark").len() as i64,
            calib_list(spec, "calib_bias").len() as i64,
            calib_list(spec, "calib_flat").len() as i64,
        ];
        for (k, c) in ["calib_dark_frames", "calib_bias_frames", "calib_flat_frames"]
            .iter().zip(spec_counts.iter()) {
            set_if_absent(result, k, &c.to_string());
        }
        let counts: i64 = ["calib_dark_frames", "calib_bias_frames", "calib_flat_frames"]
            .iter()
            .map(|k| get(result, k).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0))
            .sum();
        let ui_req = spec.get_bool("calib_cfa_requested", spec.get_bool("calib_cfa", false));
        let path = get(result, "calib_effective").unwrap_or_else(|| "none".into());
        // requested 兜底与成功路径同口径 (calib_cfa 显式值),
        // 不用界面意图键: 成功 legacy/失败 cfa 两口径曾不一致
        set_if_absent(result, "calib_requested", calib_requested_reason(spec).0);
        set_if_absent(result, "calib_effective", &path);
        // 校准帧在场但未生效时原因不得为空: 具体枚举区分
        // 无帧 / 有帧未应用 / CFA 请求落 legacy 回退。
        let reason = if path == "none" && counts > 0 && !job_ok {
            // 选了校准帧但任务早期失败未跑到校准: 明示 not_run
            "not_run"
        } else if path == "none" && counts > 0 {
            "frames_present_not_applied"
        } else if ui_req && path == "rgb-legacy" {
            "cfa_not_applied_legacy_fallback"
        } else if ui_req && counts == 0 {
            "no_frames"
        } else if path == "none" && ui_req {
            "no_frames"
        } else {
            ""
        };
        result.set("calib_reason", reason);
        set_if_absent(result, "calib_dark_subtracted", "0");
        set_if_absent(result, "calib_bias_subtracted", "0");
        // flat_applied 由 set_calib_diag 实写 has_flat; 此处
        // 仅兜底缺键写 0, 不按帧数/路径推断 (全无效平场
        // has_flat=false 时推断会误报 applied=1, 批3反例)。
        set_if_absent(result, "calib_flat_applied", "0");
        set_if_absent(result, "calib_warning_count", "0");
        set_if_absent(result, "calib_warnings_b64", "");
    }
    // 检测三件套
    {
        let path = get(result, "detect_path").unwrap_or_else(|| "unknown".into());
        set_if_absent(result, "detect_path", &path);
        // 星轨模式不做星点检测: 明示不适用, 不误报版本不匹配
        let trails_mode = spec.get_i32("mode", 0) == 2;
        result.set("detect_requested", if trails_mode { "0" } else { "1" });
        result.set("detect_effective",
            if trails_mode || path != "unknown" { if trails_mode { "0" } else { "1" } } else { "0" });
        result.set("detect_reason",
            if trails_mode { "not_applicable" }
            // 批11: 失败路径 detect 未跑到时明示 not_run, 不误报
            // engine_version_mismatch (成功却缺 detect_path 才算版本不匹配)
            else if path == "unknown" {
                if job_ok { "engine_version_mismatch" } else { "not_run" }
            } else { "" });
    }
    // drizzle 三件套 + scale/pixfrac 恒写
    {
        // requested 只认本趟 spec, 不认 result 残留 scale:
        // 上一趟/冲突路径残留的 drizzle_scale 不得冒充本趟
        // requested/effective (假生效)。未生效时 scale 恒写
        // 0.00 覆盖残留, diag 明示三件套。
        let spec_scale = spec.get_f32("drizzle_scale", 0.0);
        // 意图键 (批6): Policy 非纯天空清零 scale 时意图保留,
        // requested 认意图, reason=mode_not_deepsky 明示清零。
        let intent_scale = spec.get_f32("drizzle_requested_scale", spec_scale);
        let eff_scale = get(result, "drizzle_scale")
            .and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let req = spec_scale > 1.0 || intent_scale > 1.0;
        let eff = spec_scale > 1.0 && eff_scale > 1.0;
        result.set("drizzle_requested", b(req));
        result.set("drizzle_effective", b(eff));
        let reason = if req && !eff {
            if spec_scale <= 1.0 && intent_scale > 1.0 {
                "mode_not_deepsky"
            } else if spec.get_bool("hdr", false) {
                "conflict_hdr"
            } else if spec.get_i32("partial_mode", 0) != 0 {
                "conflict_partial"
            } else {
                "not_applied"
            }
        } else { "" };
        result.set("drizzle_reason", reason);
        if !eff {
            result.set("drizzle_scale", "0.00");
        }
        set_if_absent(result, "drizzle_pixfrac",
            &format!("{:.2}", spec.get_f32("drizzle_pixfrac", 0.0)));
    }
    // 流星融合三件套: effective = 真实输出计数 (注入像素
    // meteor_changed + 弱信号 weak_changed), 不得恒等于
    // requested。请求了但零输出明示 no_meteor_output。
    {
        let req = spec.get_bool("meteor", true);
        let count: i64 = ["meteor_changed", "weak_changed"]
            .iter()
            .map(|k| get(result, k).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0))
            .sum();
        result.set("meteor_requested", b(req));
        result.set("meteor_effective", &count.to_string());
        result.set_i64("meteor_output_px", count);
        result.set("meteor_reason",
            if req && count == 0 { "no_meteor_output" } else { "" });
    }
    // TIFF 口径恒写 (非 TIFF 输入明示 not_applicable)
    {
        let req = spec.get("tiff_domain").unwrap_or("auto").to_string();
        set_if_absent(result, "tiff_domain_requested", &req);
        set_if_absent(result, "tiff_domain_effective", "not_applicable");
        set_if_absent(result, "tiff_domain_rule", "not_tiff_input");
        let eff = get(result, "tiff_domain_effective").unwrap_or_default();
        result.set("tiff_domain_reason",
            if eff == "not_applicable" { "" } else if req == "auto" { "auto_rule" } else { "" });
    }
    // 拒绝 reason + 背景归一化 effective (引擎默认恒开明示)
    {
        let req = spec.get_bool("reject_winsor", false);
        let eff = get(result, "reject_effective").unwrap_or_else(|| "legacy".into());
        set_if_absent(result, "reject_effective", &eff);
        result.set("reject_reason",
            if req && eff != "winsorized" { "conflict_disabled" } else { "" });
        result.set("norm_bg_effective", b(spec.get_bool("norm_bg", true)));
        result.set("norm_bg_reason",
            if !spec.get_bool("norm_bg", false) && spec.get("norm_bg").is_none() {
                "engine_default_always_on"
            } else { "" });
    }
    // 缩星候选三件套 (失败路径兜底; 成功路径 job 层已恒写)
    {
        let req = get(result, "star_shrink_requested")
            .unwrap_or_else(|| b(spec.get_bool("star_shrink_nox", false)).into());
        let eff = get(result, "star_shrink_effective").unwrap_or_else(|| "0".into());
        set_if_absent(result, "star_shrink_requested", &req);
        set_if_absent(result, "star_shrink_effective", &eff);
        if get(result, "star_shrink_reason").is_none() {
            result.set("star_shrink_reason",
                if req == "1" && eff != "1" { "no_starless" } else { "" });
        }
        set_if_absent(result, "star_shrink_diag", "na");
    }
    // AI 降噪/链路 diag 兜底 (mi li 材料缺失默认 no_model)
    {
        let req = get(result, "ai_denoise_requested")
            .unwrap_or_else(|| b(spec.get_bool("ai_denoise", false)).into());
        let eff = get(result, "ai_denoise_effective").unwrap_or_else(|| "0".into());
        set_if_absent(result, "ai_denoise_requested", &req);
        set_if_absent(result, "ai_denoise_effective", &eff);
        if get(result, "ai_denoise_reason").is_none() {
            result.set("ai_denoise_reason",
                if req == "1" && eff != "1" { "no_model" } else { "" });
        }
        set_if_absent(result, "ai_denoise_diag", "na");
        set_if_absent(result, "ai_chain_diag",
            if spec.get("ai_denoise_aggregation") == Some("per_channel") {
                "order=nox>denoise_starless>shrink_stars>recompose denoise_eff=0 shrink_eff=0 base=starless agg=per_channel denoise_changed=0.000% shrink_changed=0.000% total_changed=0.000% changed_def=luma299_587_114_gt1dn_per_pixel any_changed=0.000% r_changed=0.000% g_changed=0.000% b_changed=0.000% rgb_signed_mean_dn=0.000/0.000/0.000 channel_def=any_rgb_gt1dn_per_pixel_total"
            } else {
                "order=nox>denoise_starless>shrink_stars>recompose denoise_eff=0 shrink_eff=0 base=starless agg=global_scalar denoise_changed=0.000% shrink_changed=0.000% total_changed=0.000% changed_def=luma299_587_114_gt1dn_per_pixel any_changed=0.000% r_changed=0.000% g_changed=0.000% b_changed=0.000% rgb_signed_mean_dn=0.000/0.000/0.000 channel_def=any_rgb_gt1dn_per_pixel_total"
            });
    }
    // 彗星三件套 (批6): req=job 意图, eff=合成完成
    // (comet_center 在场), 失败 reason 枚举恒写不靠缺键。
    {
        let req = spec.get("job") == Some("comet");
        let eff = req && get(result, "comet_center").is_some();
        result.set("comet_requested", b(req));
        result.set("comet_effective", b(eff));
        let reason = if req && !eff {
            get(result, "comet_reason").filter(|v| !v.is_empty())
                .unwrap_or_else(|| "comet_failed".into())
        } else { String::new() };
        result.set("comet_reason", &reason);
        result.set("comet_adaptive_effective",
            b(req && spec.get_bool("comet_adaptive", true)));
    }
    // 流星加强结构化三件套 (批6): requested=意图档,
    // effective=实际加强档 (planned>0), reason 枚举。
    {
        let spec_level = spec.get_i32("meteor_enhance", 0).clamp(0, 2);
        let req = spec.get_i32("meteor_enhance_requested", spec_level).clamp(0, 2);
        let planned: i64 = get(result, "meteor_enhance_planned")
            .and_then(|v| v.parse().ok()).unwrap_or(0);
        let level: i64 = get(result, "meteor_enhance_level")
            .and_then(|v| v.parse().ok()).unwrap_or(spec_level as i64);
        let eff = if planned > 0 { level } else { 0 };
        result.set_i64("meteor_enhance_requested", req as i64);
        result.set_i64("meteor_enhance_effective", eff);
        result.set("meteor_enhance_reason",
            if req > 0 && eff == 0 {
                if spec_level == 0 { "mode_not_meteor_fusion" }
                else { "no_trusted_trails" }
            } else { "" });
    }
    // 开关残留三件套 (批8): clip/gradient 此前只有 summary
    // 文本, 无结构化对账; 无效场景 (纯净关/深空/地景/去光
    // 污染关) 像素同值须 reason 明示, 不假生效。
    {
        let req = spec.get_bool("clip_chroma_guard", true);
        let applied = get(result, "clip_applied").as_deref() == Some("1");
        result.set("clip_chroma_guard_requested", b(req));
        result.set("clip_chroma_guard_effective", b(req && applied));
        result.set("clip_chroma_guard_reason",
            if req && !applied {
                if !spec.get_bool("purity", true) { "purity_off" } else { "not_applied" }
            } else { "" });
    }
    {
        // effective = 实际施加的 glow 强度档; -1 = 档位未施加
        // (只做粗网格/地景线性梯度/去光污染关), reason 区分。
        let level = spec.get_i32("gradient_level", 1).clamp(0, 2);
        let mode = spec.get_i32("mode", 0);
        let (eff, reason): (i64, &str) =
            if !spec.get_bool("remove_gradient", true) { (-1, "gradient_off") }
            else if mode == 0 { (-1, "landscape_level_not_applied") }
            else if mode == 2 { (-1, "mode_not_applied") }
            else if !spec.get_bool("sky_flatten", true) { (-1, "sky_flatten_off") }
            else if spec.get_bool("tone_deepsky", false) && level >= 1
                && std::env::var("SF_DEEPSKY_GLOW").map(|v| v != "1").unwrap_or(true) {
                (-1, "deepsky_glow_skipped")
            } else if level == 0 { (0, "coarse_only") }
            else { (level as i64, "") };
        result.set_i64("gradient_level_requested", level as i64);
        result.set_i64("gradient_level_effective", eff);
        result.set("gradient_level_reason", reason);
    }
    {
        // interp 核: requested 来源已有, 补 reason 恒写
        // (drizzle 下核不参与 warp; 旧键来源明示 legacy)。
        let req = get(result, "interp_kernel_requested").unwrap_or_else(|| "default".into());
        set_if_absent(result, "interp_kernel_requested", &req);
        set_if_absent(result, "interp_kernel", "unknown");
        let reason = if spec.get_f32("drizzle_scale", 0.0) > 1.0 {
            "drizzle_kernel_replaces_warp"
        } else if req.starts_with("spec:interp_cubic=") {
            "legacy_spec_key"
        } else { "" };
        result.set("interp_kernel_reason", reason);
    }
    // 视频数据计数恒写 (无轨迹/无生长数据写 0, 不靠缺键猜)
    set_if_absent(result, "meteor_video_trails", "0");
    set_if_absent(result, "meteor_video_craft_excluded", "0");
    set_if_absent(result, "meteor_video_head_known", "0");
    set_if_absent(result, "growth_frames", "0");
}


#[cfg(test)]
mod effective_triples_tests {
    use super::{parse_spec, set_effective_triples, JobResult};
    fn run(spec_text: &str, preset: &[(&str, &str)]) -> JobResult {
        let spec = parse_spec(spec_text);
        let mut r = JobResult::new();
        for (k, v) in preset { r.set(k, v); }
        set_effective_triples(&spec, &mut r, true);
        r
    }
    fn get(r: &JobResult, k: &str) -> String {
        r.kv.iter().rev().find(|(kk, _)| kk == k).map(|(_, v)| v.clone())
            .unwrap_or_else(|| panic!("缺键 {k}"))
    }
    #[test]
    fn batch6_comet_intent_enhance_triples() {
        // 彗星成功/失败两路恒写
        let ok = run("job=comet\ncomet_adaptive=0\n",
            &[("comet_center","10.00,20.00")]);
        assert_eq!(get(&ok,"comet_requested"),"1");
        assert_eq!(get(&ok,"comet_effective"),"1");
        assert_eq!(get(&ok,"comet_reason"),"");
        assert_eq!(get(&ok,"comet_adaptive_effective"),"0");
        let bad = run("job=comet\n", &[("comet_reason","insufficient_frames")]);
        assert_eq!(get(&bad,"comet_effective"),"0");
        assert_eq!(get(&bad,"comet_reason"),"insufficient_frames");
        let stack = run("job=stack\n", &[]);
        assert_eq!(get(&stack,"comet_requested"),"0");
        // drizzle 意图清零明示
        let dz = run("job=stack\ndrizzle_scale=0\ndrizzle_requested_scale=2.0\n", &[]);
        assert_eq!(get(&dz,"drizzle_requested"),"1");
        assert_eq!(get(&dz,"drizzle_effective"),"0");
        assert_eq!(get(&dz,"drizzle_reason"),"mode_not_deepsky");
        // 加强意图清零 / 无可信轨迹 / 生效
        let e1 = run("job=stack\nmeteor_enhance=0\nmeteor_enhance_requested=2\n", &[]);
        assert_eq!(get(&e1,"meteor_enhance_requested"),"2");
        assert_eq!(get(&e1,"meteor_enhance_effective"),"0");
        assert_eq!(get(&e1,"meteor_enhance_reason"),"mode_not_meteor_fusion");
        let e2 = run("job=stack\nmeteor_enhance=2\nmeteor_enhance_requested=2\n",
            &[("meteor_enhance_planned","0"),("meteor_enhance_level","2")]);
        assert_eq!(get(&e2,"meteor_enhance_reason"),"no_trusted_trails");
        let e3 = run("job=stack\nmeteor_enhance=2\nmeteor_enhance_requested=2\n",
            &[("meteor_enhance_planned","3"),("meteor_enhance_level","2")]);
        assert_eq!(get(&e3,"meteor_enhance_effective"),"2");
        assert_eq!(get(&e3,"meteor_enhance_reason"),"");
    }

    #[test]
    fn batch11_detect_not_run_on_failure() {
        // 失败路径 detect 未跑: reason=not_run 不误报版本不匹配
        let spec = parse_spec("job=stack\nmode=1\n");
        let mut r = JobResult::new();
        set_effective_triples(&spec, &mut r, false);
        assert_eq!(get(&r, "detect_reason"), "not_run");
        assert_eq!(get(&r, "detect_effective"), "0");
        // 成功却缺 detect_path 仍报版本不匹配
        let ok = run("job=stack\nmode=1\n", &[]);
        assert_eq!(get(&ok, "detect_reason"), "engine_version_mismatch");
    }

    #[test]
    fn batch8_switch_residue_triples() {
        // clip: 纯净关时请求不生效明示; 纯净开且 clip 已应用生效
        let r = run("job=stack\nclip_chroma_guard=1\npurity=0\n",
            &[("clip_applied","0")]);
        assert_eq!(get(&r,"clip_chroma_guard_requested"),"1");
        assert_eq!(get(&r,"clip_chroma_guard_effective"),"0");
        assert_eq!(get(&r,"clip_chroma_guard_reason"),"purity_off");
        let r = run("job=stack\nclip_chroma_guard=1\npurity=1\n",
            &[("clip_applied","1")]);
        assert_eq!(get(&r,"clip_chroma_guard_effective"),"1");
        assert_eq!(get(&r,"clip_chroma_guard_reason"),"");
        // gradient: 深空/地景档位未施加, 非深空标准档生效, 轻档粗网格
        let r = run("job=stack\nmode=1\ntone_deepsky=1\ngradient_level=2\n", &[]);
        assert_eq!(get(&r,"gradient_level_requested"),"2");
        assert_eq!(get(&r,"gradient_level_effective"),"-1");
        assert_eq!(get(&r,"gradient_level_reason"),"deepsky_glow_skipped");
        let r = run("job=stack\nmode=0\ngradient_level=2\n", &[]);
        assert_eq!(get(&r,"gradient_level_reason"),"landscape_level_not_applied");
        let r = run("job=stack\nmode=1\ntone_deepsky=0\ngradient_level=1\n", &[]);
        assert_eq!(get(&r,"gradient_level_effective"),"1");
        assert_eq!(get(&r,"gradient_level_reason"),"");
        let r = run("job=stack\nmode=1\ntone_deepsky=0\ngradient_level=0\n", &[]);
        assert_eq!(get(&r,"gradient_level_effective"),"0");
        assert_eq!(get(&r,"gradient_level_reason"),"coarse_only");
        let r = run("job=stack\nmode=1\nremove_gradient=0\ngradient_level=2\n", &[]);
        assert_eq!(get(&r,"gradient_level_reason"),"gradient_off");
        // interp: 旧键来源明示, drizzle 下核不参与
        let r = run("job=stack\ninterp_cubic=1\n",
            &[("interp_kernel","cubic"),("interp_kernel_requested","spec:interp_cubic=1")]);
        assert_eq!(get(&r,"interp_kernel_reason"),"legacy_spec_key");
        let r = run("job=stack\ndrizzle_scale=2.0\n",
            &[("interp_kernel","lanczos3"),("interp_kernel_requested","default")]);
        assert_eq!(get(&r,"interp_kernel_reason"),"drizzle_kernel_replaces_warp");
    }
    #[test]
    fn pano_inputs_preserve_mixed_order() {
        use super::{pano_inputs, PanoInput};
        // RAW/JPG 混排: pano_input 逐行即选图顺序, 不打乱相邻关系
        let spec = parse_spec(
            "job=pano\npano_input=argb:100,80,/a.argb\npano_input=raw:/b.dng\npano_input=argb:100,80,/c.argb\n");
        let (inputs, ordered) = pano_inputs(&spec).unwrap();
        assert!(ordered);
        assert_eq!(inputs, vec![
            PanoInput::Argb(100, 80, "/a.argb".into()),
            PanoInput::Raw("/b.dng".into()),
            PanoInput::Argb(100, 80, "/c.argb".into()),
        ]);
        // 旧口径兼容: image_raw 在 image 之前, ordered=false 明示
        let legacy = parse_spec("job=pano\nimage=100,80,/a.argb\nimage_raw=/b.dng\n");
        let (inputs, ordered) = pano_inputs(&legacy).unwrap();
        assert!(!ordered);
        assert_eq!(inputs[0], PanoInput::Raw("/b.dng".into()));
        assert!(pano_inputs(&parse_spec("job=pano\npano_input=bogus\n")).is_err());
    }
    #[test]
    fn triples_all_groups_present_and_failures_named() {
        // 五失败场景: SPCC无目录/HDR无包围/校准无帧/drizzle冲突 + detect未知
        let r = run(
            "job=stack\nspcc_requested=1\nhdr=1\ncalib_cfa=0\ncalib_cfa_requested=1\ndrizzle_scale=2.0\nmeteor=1\nreject_winsor=1\n",
            &[("spcc_requested","1"),("spcc_effective","0"),
              ("spcc_unavailable_reason","catalog_unavailable"),
              ("hdr_requested","1"),("hdr_effective","0"),
              ("calib_effective","none"),("calib_dark_frames","0"),
              ("calib_bias_frames","0"),("calib_flat_frames","0"),
              ("detect_path","gamma-proxy"),("reject_effective","legacy"),
              ("meteor_changed","1234"),("weak_changed","56")]);
        assert_eq!(get(&r,"spcc_reason"),"catalog_unavailable");
        assert_eq!(get(&r,"hdr_reason"),"no_bracket");
        assert_eq!(get(&r,"calib_reason"),"no_frames");
        assert_eq!(get(&r,"drizzle_requested"),"1");
        assert_eq!(get(&r,"drizzle_effective"),"0");
        assert_eq!(get(&r,"drizzle_reason"),"conflict_hdr");
        assert_eq!(get(&r,"drizzle_scale"),"0.00");
        assert_eq!(get(&r,"detect_effective"),"1");
        assert_eq!(get(&r,"meteor_effective"),"1290");
        assert_eq!(get(&r,"meteor_output_px"),"1290");
        assert_eq!(get(&r,"meteor_reason"),"");
        assert_eq!(get(&r,"reject_reason"),"conflict_disabled");
        assert_eq!(get(&r,"tiff_domain_effective"),"not_applicable");
        assert_eq!(get(&r,"meteor_video_trails"),"0");
        assert_eq!(get(&r,"growth_frames"),"0");
        assert_eq!(get(&r,"norm_bg_effective"),"1");
        assert_eq!(get(&r,"norm_bg_reason"),"engine_default_always_on");
        // SPCC未解出
        let r2 = run("job=stack\nspcc_requested=1\n",
            &[("spcc_requested","1"),("spcc_effective","0"),
              ("spcc_unavailable_reason","solve_failed")]);
        assert_eq!(get(&r2,"spcc_reason"),"solve_failed");
        // 全关: 三件套齐全且 reason 空
        let r3 = run("job=stack\nhdr=0\ndrizzle_scale=0.0\nmeteor=0\n",
            &[("spcc_requested","0"),("spcc_effective","0"),
              ("hdr_requested","0"),("hdr_effective","0"),
              ("calib_effective","none"),("detect_path","linear-hires"),
              ("reject_effective","legacy")]);
        for f in ["spcc","hdr","calib","detect","drizzle","meteor"] {
            assert!(!get(&r3,&format!("{f}_reason")).is_empty() == false, "{f}");
        }
        assert_eq!(get(&r3,"meteor_requested"),"0");
        assert_eq!(get(&r3,"meteor_effective"),"0");
        assert_eq!(get(&r3,"drizzle_scale"),"0.00");
        // 流星请求但零输出: effective=0 + 原因枚举
        let r4 = run("job=stack\nmeteor=1\n",
            &[("meteor_changed","0"),("weak_changed","0")]);
        assert_eq!(get(&r4,"meteor_requested"),"1");
        assert_eq!(get(&r4,"meteor_effective"),"0");
        assert_eq!(get(&r4,"meteor_reason"),"no_meteor_output");
        // drizzle 残留: spec 关但 result 残留 scale=2.00,
        // 不得假 requested/effective, scale 覆盖回 0.00
        let r5 = run("job=stack\ndrizzle_scale=0.0\nmeteor=0\n",
            &[("drizzle_scale","2.00"),("drizzle_pixfrac","0.70")]);
        assert_eq!(get(&r5,"drizzle_requested"),"0");
        assert_eq!(get(&r5,"drizzle_effective"),"0");
        assert_eq!(get(&r5,"drizzle_scale"),"0.00");
        assert_eq!(get(&r5,"drizzle_reason"),"");
        // drizzle 与 HDR 冲突原因枚举
        let r6 = run("job=stack\ndrizzle_scale=2.0\nhdr=1\nmeteor=0\n", &[]);
        assert_eq!(get(&r6,"drizzle_requested"),"1");
        assert_eq!(get(&r6,"drizzle_effective"),"0");
        assert_eq!(get(&r6,"drizzle_reason"),"conflict_hdr");
        // 校准帧在场但未生效: 原因非空具体枚举
        let r7 = run("job=stack\ncalib_cfa_requested=1\nmeteor=0\n",
            &[("calib_effective","none"),("calib_dark_frames","5"),
              ("calib_bias_frames","5"),("calib_flat_frames","0")]);
        assert_eq!(get(&r7,"calib_reason"),"frames_present_not_applied");
        // CFA 请求落 legacy 回退
        let r8 = run("job=stack\ncalib_cfa_requested=1\nmeteor=0\n",
            &[("calib_effective","rgb-legacy"),("calib_dark_frames","5"),
              ("calib_bias_frames","0"),("calib_flat_frames","0")]);
        assert_eq!(get(&r8,"calib_reason"),"cfa_not_applied_legacy_fallback");
        // 批3反例1: 失败路径 result 无 spcc 键, requested
        // 回读 spec 不静默写 0, reason 明示
        let r9 = run("job=stack\nspcc_requested=1\nmeteor=0\n", &[]);
        assert_eq!(get(&r9,"spcc_requested"),"1");
        assert_eq!(get(&r9,"spcc_effective"),"0");
        assert_eq!(get(&r9,"spcc_reason"),"not_solved");
        assert_eq!(get(&r9,"spcc_unavailable_reason"),"not_solved");
        let r10 = run("job=stack\nspcc=1\nspcc_unavailable=missing_hint\nmeteor=0\n", &[]);
        assert_eq!(get(&r10,"spcc_requested"),"1");
        assert_eq!(get(&r10,"spcc_reason"),"missing_hint");
        // 批3反例2: flat_applied 不按帧数/路径推断, 缺实写
        // 兜底 0 (全无效平场不误报 applied=1)
        let r11 = run("job=stack\nmeteor=0\n",
            &[("calib_effective","cfa"),("calib_flat_frames","8")]);
        assert_eq!(get(&r11,"calib_flat_applied"),"0");
        let r12 = run("job=stack\nmeteor=0\n",
            &[("calib_effective","cfa"),("calib_flat_frames","8"),
              ("calib_flat_applied","1")]);
        assert_eq!(get(&r12,"calib_flat_applied"),"1");
        // 批13: 早期失败 (job_ok=false) 三件套 reason=not_run,
        // 不误报 no_bracket/not_solved; 校准帧计数按 spec 回填,
        // requested 与成功路径同口径 legacy
        let spec13 = parse_spec("job=stack\nspcc_requested=1\nhdr=1\ncalib_cfa=0\ncalib_cfa_requested=1\ncalib_dark=/x/d1.dng\nmeteor=0\n");
        let mut r13 = JobResult::new();
        set_effective_triples(&spec13, &mut r13, false);
        assert_eq!(get(&r13,"spcc_reason"),"not_run");
        assert_eq!(get(&r13,"hdr_reason"),"not_run");
        assert_eq!(get(&r13,"hdr_groups_b64"),"");
        assert_eq!(get(&r13,"calib_reason"),"not_run");
        assert_eq!(get(&r13,"calib_dark_frames"),"1");
        assert_eq!(get(&r13,"calib_requested"),"legacy");
        // 早期失败但 SPCC 原因启动前已知 (missing_hint) 保留具体码
        let spec14 = parse_spec("job=stack\nspcc_requested=1\nspcc_unavailable=missing_hint\nmeteor=0\n");
        let mut r14 = JobResult::new();
        set_effective_triples(&spec14, &mut r14, false);
        assert_eq!(get(&r14,"spcc_reason"),"missing_hint");
        // 关臂 unavailable_reason 恒写空
        assert_eq!(get(&r3,"spcc_unavailable_reason"),"");
        // 场景 diag 原始行 (验收贴行证明)
        for (tag, rr, keys) in [
            ("meteor_count", &r, &["meteor_requested","meteor_effective","meteor_output_px","meteor_reason"][..]),
            ("meteor_zero", &r4, &["meteor_requested","meteor_effective","meteor_reason"][..]),
            ("drizzle_residue", &r5, &["drizzle_requested","drizzle_effective","drizzle_scale","drizzle_reason"][..]),
            ("drizzle_hdr", &r6, &["drizzle_requested","drizzle_effective","drizzle_scale","drizzle_reason"][..]),
            ("calib_frames", &r7, &["calib_requested","calib_effective","calib_reason"][..]),
            ("calib_legacy", &r8, &["calib_requested","calib_effective","calib_reason"][..]),
        ] {
            for k in keys { eprintln!("DIAG {tag} {k}={}", get(rr, k)); }
        }
    }
}

/// v3.1.4-diag: 把 spec 的诊断开关翻译到引擎环境开关 (见 run_job)。
///
/// 残留守卫: 记录哪些 env 是上一趟 spec 写进去的。键缺省时只清
/// 这类残留, 主机在进程启动前预置的 env (A/B 工作流) 不动; 键
/// 显式给出时以 spec 为准并更新记录。旧实现缺省不动 env, 而壳
/// 旧版 tone_deepsky 关时不写键, 导致深空调性同进程内关不掉。
fn apply_diag_switches(spec: &Spec) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static SPEC_SET: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut spec_set = SPEC_SET
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // (spec 键, env 名, 布尔语义: 值=="1" 才 set, 否则 remove;
    //  非布尔为强度值原样透传: jpg_neut v68.34 / ds_bg_sub
    //  v68.37 深空背景扣除量 / ds_tex v68.39 深空纹理保全)
    for (key, env_name, is_bool) in [
        ("jpg_neut", "SF_JPG_NEUT", false),
        ("ds_bg_sub", "SF_DS_BG_SUB", false),
        ("ds_tex", "SF_DS_TEX", false),
        ("diag_no_a1", "SF_NO_A1", true),
        ("diag_no_chroma_stack", "SF_NO_CHROMA_STACK", true),
        ("tone_deepsky", "SF_TONE_DEEPSKY", true),
        // v70: Winsorized 拒绝高级选项 (默认关=legacy 保锚)
        ("reject_winsor", "SF_REJECT_MODE", true),
    ] {
        match spec.get(key) {
            Some(v) if !is_bool || v == "1" => {
                std::env::set_var(env_name, if is_bool { "1" } else { v });
                spec_set.insert(key);
            }
            Some(_) => {
                std::env::remove_var(env_name);
                spec_set.remove(key);
            }
            None => {
                if spec_set.remove(key) {
                    std::env::remove_var(env_name);
                }
            }
        }
    }
}

/// 当前诊断模式标识 (result 的 diag_mode 键; 读环境开关的实际状态)。
fn diag_mode_label() -> &'static str {
    match (
        std::env::var("SF_NO_A1").is_ok(),
        std::env::var("SF_NO_CHROMA_STACK").is_ok(),
    ) {
        (true, true) => "NO_A1+NO_CHROMA_STACK",
        (true, false) => "NO_A1",
        (false, true) => "NO_CHROMA_STACK",
        (false, false) => "off",
    }
}

/// 摘要首行的诊断模式自报 (用户可见文案; 任一诊断开关生效时
/// 才出现, 防混淆)。v3.1.5 正式版: 无开关时不输出此行 (诊断
/// 勾选框不进正式版, 引擎 spec/env 开关保留)。
fn diag_summary_line() -> String {
    match diag_mode_label() {
        "NO_A1" => "诊断模式: NO_A1 (A1 背景层防漏光已关)\n".to_string(),
        "NO_CHROMA_STACK" => {
            "诊断模式: NO_CHROMA_STACK (堆栈域色度收缩已关)\n".to_string()
        }
        "NO_A1+NO_CHROMA_STACK" => {
            "诊断模式: NO_A1 + NO_CHROMA_STACK (两机制全关)\n".to_string()
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod engine_crate_version_tests {
    use super::{apply_diag_switches, parse_spec, run_job, ENGINE_CRATE_VERSION};

    /// env 是进程全局状态: 两个 tone_deepsky 测试串行跑, 防互相串扰。
    fn tone_env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }


    /// env 是进程全局状态, 而 cargo test 并行跑其它渲染测试:
    /// tone 测试在子进程里跑本体 (重跑自身单个测试), 父进程
    /// 不碰 SF_TONE_DEEPSKY, 免得串扰并行测试的调性输出。
    /// 返回 true = 已在子进程完成 (父进程直接通过)。
    fn tone_test_in_child(name: &str) -> bool {
        if std::env::var("SF_TONE_TEST_CHILD").as_deref() == Ok(name) {
            return false;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture"])
            .env("SF_TONE_TEST_CHILD", name)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "子进程 {name} 失败:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        true
    }

    /// 深空调性关不掉回归: 同进程内纯天空趟 (tone_deepsky=1) 后,
    /// 下一趟 spec 不带键 (旧壳关时不写 / 地景) 或显式 0, env 残留
    /// 必须清掉; 主机预置 env 且无前趟 spec 写入时缺省保持。
    #[test]
    fn tone_deepsky_env_residue_cleared_between_jobs() {
        if tone_test_in_child("job::engine_crate_version_tests::tone_deepsky_env_residue_cleared_between_jobs") {
            return;
        }
        let _guard = tone_env_lock();
        let saved = std::env::var("SF_TONE_DEEPSKY").ok();
        // 主机预置 + 缺省: 保持 (env 口径 A/B 工作流)
        std::env::set_var("SF_TONE_DEEPSKY", "1");
        apply_diag_switches(&parse_spec("job=stack\nmode=0\n"));
        assert_eq!(std::env::var("SF_TONE_DEEPSKY").as_deref(), Ok("1"));
        // 纯天空趟开 -> 地景趟缺省: 残留清除
        apply_diag_switches(&parse_spec("job=stack\nmode=1\ntone_deepsky=1\n"));
        assert_eq!(std::env::var("SF_TONE_DEEPSKY").as_deref(), Ok("1"));
        apply_diag_switches(&parse_spec("job=stack\nmode=0\n"));
        assert!(std::env::var("SF_TONE_DEEPSKY").is_err());
        // 开 -> 手动关显式 0: 清除; 再缺省仍关
        apply_diag_switches(&parse_spec("job=stack\nmode=1\ntone_deepsky=1\n"));
        apply_diag_switches(&parse_spec("job=stack\nmode=1\ntone_deepsky=0\n"));
        assert!(std::env::var("SF_TONE_DEEPSKY").is_err());
        apply_diag_switches(&parse_spec("job=stack\nmode=1\n"));
        assert!(std::env::var("SF_TONE_DEEPSKY").is_err());
        match saved {
            Some(v) => std::env::set_var("SF_TONE_DEEPSKY", v),
            None => std::env::remove_var("SF_TONE_DEEPSKY"),
        }
    }

    /// 同进程连续两任务回归 (用户报告原景): 先纯天空深空调性开,
    /// 再地景关 (spec 不带 tone_deepsky 键 = 旧壳关时写法; 新壳写
    /// 显式 0 亦须同结果), 第二趟输出须与冷启动单独跑地景逐字节
    /// 一致。修复前第二趟带 SF_TONE_DEEPSKY 残留, 本测试失败。
    /// 合成地景帧: 天空渐变 + 星点逐帧漂移 + 固定山脊剪影。
    #[test]
    fn consecutive_sky_then_landscape_matches_cold_landscape() {
        if tone_test_in_child("job::engine_crate_version_tests::consecutive_sky_then_landscape_matches_cold_landscape") {
            return;
        }
        let _guard = tone_env_lock();
        let saved = std::env::var("SF_TONE_DEEPSKY").ok();
        std::env::remove_var("SF_TONE_DEEPSKY");
        let dir = temp_path("tone-leak");
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (384usize, 288usize);
        // 确定性伪随机星表 (xorshift64*)
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut rnd = move || {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            ((seed.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let stars: Vec<(f64, f64, f64)> = (0..140)
            .map(|_| (10.0 + rnd() * (w as f64 - 20.0), 8.0 + rnd() * h as f64 * 0.54, 60.0 + rnd() * 140.0))
            .collect();
        let mut frame_paths = Vec::new();
        for i in 0..4 {
            let (dx, dy) = (i as f64 * 1.5, i as f64 * 0.7);
            let mut buf = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let horizon = h as f64 * 0.70 + 14.0 * (x as f64 / w as f64 * 5.0).sin();
                    let v = if y as f64 > horizon {
                        9.0 + (y as f64 - horizon) * 0.02
                    } else {
                        34.0 - 16.0 * (y as f64 / h as f64)
                    };
                    let o = (y * w + x) * 4;
                    buf[o] = (v * 1.15).clamp(0.0, 255.0) as u8; // B
                    buf[o + 1] = v.clamp(0.0, 255.0) as u8; // G
                    buf[o + 2] = (v * 0.92).clamp(0.0, 255.0) as u8; // R
                    buf[o + 3] = 255;
                }
            }
            for &(sx, sy, amp) in &stars {
                let (cx, cy) = (sx + dx, sy + dy);
                for yy in (cy as i32 - 6)..=(cy as i32 + 6) {
                    for xx in (cx as i32 - 6)..=(cx as i32 + 6) {
                        if xx >= 0 && (xx as usize) < w && yy >= 0 && (yy as usize) < h {
                            let d2 = (xx as f64 + 0.5 - cx).powi(2) + (yy as f64 + 0.5 - cy).powi(2);
                            let add = amp * (-d2 / (2.0 * 1.4f64.powi(2))).exp();
                            let o = (yy as usize * w + xx as usize) * 4;
                            for c in 0..3 {
                                buf[o + c] = (buf[o + c] as f64 + add).min(255.0) as u8;
                            }
                        }
                    }
                }
            }
            let p = dir.join(format!("f{i}.argb"));
            std::fs::write(&p, &buf).unwrap();
            frame_paths.push(p);
        }
        // tone: None = spec 不带键 (旧壳关), Some(0/1) = 显式
        let run = |name: &str, mode: i32, tone: Option<i32>| -> Vec<u8> {
            let mut spec = format!(
                "job=stack\nengine=linear\nmode={mode}\nground_denoise=1\n\
                 remove_gradient=1\nmeteor=1\npurity=1\nenhance=1\nmw=1\n\
                 sky_flatten=1\nexport_float=0\n"
            );
            if let Some(t) = tone {
                spec.push_str(&format!("tone_deepsky={t}\n"));
            }
            spec.push_str(&format!(
                "horizon_offset=0.0\ngradient_level=1\ndenoise_level=0\n\
                 width={w}\nheight={h}\ntemp_dir={}\nout_prefix={}\n",
                dir.display(),
                dir.join(name).display()
            ));
            for p in &frame_paths {
                spec.push_str(&format!("frame=argb:{}\n", p.display()));
            }
            let spec_path = dir.join(format!("{name}.spec"));
            let result_path = dir.join(format!("{name}.result"));
            std::fs::write(&spec_path, spec).unwrap();
            let mut prog = |_: i32, _: i32, _: &str| {};
            assert_eq!(run_job(&spec_path, &result_path, &mut prog), 0, "{name} 应成功");
            let result = std::fs::read_to_string(&result_path).unwrap();
            assert!(result.lines().any(|l| l == "ok=1"), "{name} result: {result}");
            std::fs::read(dir.join(format!("{name}.argb"))).unwrap()
        };
        // 冷启动地景 (进程内此前无纯天空趟)
        let cold = run("land_cold", 0, None);
        // 同进程: 纯天空深空调性开 -> 地景关 (不带键 / 显式 0 各一趟)
        let _sky = run("sky_on", 1, Some(1));
        let after_absent = run("land_after_absent", 0, None);
        let _sky2 = run("sky_on2", 1, Some(1));
        let after_explicit0 = run("land_after_expl0", 0, Some(0));
        let diff = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(x, y)| x != y).count();
        assert_eq!(
            diff(&cold, &after_absent), 0,
            "纯天空后地景(不带键)与冷启动地景应逐字节一致, 实差 {}/{} 字节",
            diff(&cold, &after_absent), cold.len()
        );
        assert_eq!(
            diff(&cold, &after_explicit0), 0,
            "纯天空后地景(显式0)与冷启动地景应逐字节一致, 实差 {}/{} 字节",
            diff(&cold, &after_explicit0), cold.len()
        );
        match saved {
            Some(v) => std::env::set_var("SF_TONE_DEEPSKY", v),
            None => std::env::remove_var("SF_TONE_DEEPSKY"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "sf-cratever-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn result_reports_crate_version_on_success_and_failure_paths() {
        // 未知 job 走失败路径, result 仍须自报 crate 版本供 diag 对账。
        let spec = temp_path("spec");
        let result = temp_path("result");
        std::fs::write(&spec, "job=bogus\n").unwrap();
        let mut prog = |_: i32, _: i32, _: &str| {};
        assert_eq!(run_job(&spec, &result, &mut prog), 1);
        let text = std::fs::read_to_string(&result).unwrap();
        assert!(
            text.contains(&format!("engine_crate_version={}\n", ENGINE_CRATE_VERSION)),
            "result 缺 engine_crate_version: {text}"
        );
        assert_eq!(ENGINE_CRATE_VERSION, env!("CARGO_PKG_VERSION"));
        let _ = std::fs::remove_file(&spec);
        let _ = std::fs::remove_file(&result);

        // spec 不可读的早退路径同样自报。
        let missing = temp_path("missing");
        let result2 = temp_path("result2");
        assert_eq!(run_job(&missing, &result2, &mut prog), 1);
        let text2 = std::fs::read_to_string(&result2).unwrap();
        assert!(text2.contains(&format!("engine_crate_version={}\n", ENGINE_CRATE_VERSION)));
        let _ = std::fs::remove_file(&result2);
    }
}

/// 帧探测: 每行 `supported,displayW,displayH,reason_b64,kind`,
/// kind = fits | tiff | dng | raw (相机 RAW 直读, 不支持时 supported=0 且 reason 给原因)
/// | none (JPG/PNG 等走 argb)。FITS 只探测头部元数据，不解码整幅图像；
/// 其它格式先试 DNG 原生解码, 不支持再试 LibRaw,
/// 故 Pentax DNG 等 DNG 解码器不支持的也能直读。
/// TIFF 口径请求: spec tiff_domain=auto|linear|srgb (缺省 auto);
/// 非法值明确报错, 不静默回退 (壳恒写, 见 NativeEngine)。
fn tiff_domain_spec(spec: &Spec) -> Result<crate::tiff::TiffDomain, String> {
    match spec.get("tiff_domain") {
        None => Ok(crate::tiff::TiffDomain::Auto),
        Some(v) => crate::tiff::TiffDomain::parse(v),
    }
}

fn job_probe(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let mut lines = Vec::new();
    for (kind, path) in &spec.frames {
        if kind == "fits" {
            match crate::fits::FitsStream::open(Path::new(path)) {
                Ok(meta) => lines.push(format!("1,{},{},{},fits", meta.width, meta.height,
                    b64_encode(meta.describe().as_bytes()))),
                Err(e) => lines.push(format!("0,0,0,{},fits", b64_encode(e.as_bytes()))),
            }
            continue;
        }
        if kind == "tiff" {
            match tiff_domain_spec(spec)
                .and_then(|d| crate::tiff::TiffStream::open_with_domain(Path::new(path), d)) {
                Ok(meta) => lines.push(format!("1,{},{},{},tiff", meta.width, meta.height,
                    b64_encode(meta.describe().as_bytes()))),
                Err(e) => lines.push(format!("0,0,0,{},tiff", b64_encode(e.as_bytes()))),
            }
            continue;
        }
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let p = dng::probe(&data);
        if p.supported {
            lines.push(format!("1,{},{},{},dng", p.display_width, p.display_height,
                b64_encode(p.reason.clone().unwrap_or_default().as_bytes())));
            continue;
        }
        #[cfg(feature = "camraw")]
        {
            match crate::camraw::probe(Path::new(path)) {
                Ok(meta) => match crate::camraw::meta_to_probe(&meta) {
                    Ok(rp) => lines.push(format!("1,{},{},,raw", rp.display_width, rp.display_height)),
                    Err(e) => lines.push(format!("0,0,0,{},raw", b64_encode(e.as_bytes()))),
                },
                Err(_) => lines.push(format!("0,{},{},{},none", p.display_width, p.display_height,
                    b64_encode(p.reason.clone().unwrap_or_default().as_bytes()))),
            }
            continue;
        }
        #[cfg(not(feature = "camraw"))]
        lines.push(format!(
            "0,{},{},{},none",
            p.display_width,
            p.display_height,
            b64_encode(p.reason.clone().unwrap_or_default().as_bytes())
        ));
    }
    result.set("probes", &lines.join(";"));
    Ok(())
}

/// 相机 RAW / DNG 渲染成 8 位 ARGB 平面 (全景输入与蒙版底图预览共用):
/// 去马赛克到线性 sRGB 平面, 按绿通道 99.9 分位自动曝光, gamma 1/2.2,
/// 盒式降采样到长边 max_dim。分带处理, 不物化全幅 f32 平面。
#[cfg(feature = "camraw")]
fn render_raw_argb(path: &Path, max_dim: i32) -> Result<pano::Image, String> {
    let (meta, kind, bayer) = crate::camraw::decode(path)?;
    if kind != 0 {
        return Err(format!(
            "相机 RAW 数据为 {} 通道而非 Bayer 单通道 ({}), 不支持; 像素偏移移/mRAW/sRAW/小尺寸无损档请改用标准 RAW 档位",
            crate::camraw::kind_name(kind),
            path.display()
        ));
    }
    let p = crate::camraw::meta_to_probe(&meta)?;
    render_bayer_argb(&bayer, &p, max_dim)
}

/// DNG 渲染 (蒙版底图): 与相机 RAW 同一渲染口径。
fn render_dng_argb(path: &Path, max_dim: i32) -> Result<pano::Image, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let p = dng::probe(&data);
    if !p.supported {
        return Err(p.reason.clone().unwrap_or_else(|| "DNG 不受支持".into()));
    }
    let bayer = dng::decode_bayer(&data, &p).map_err(|e| e.0)?;
    render_bayer_argb(&bayer, &p, max_dim)
}

fn render_bayer_argb(bayer: &[u16], p: &dng::Probe, max_dim: i32) -> Result<pano::Image, String> {
    let (dw, dh) = (p.display_width, p.display_height);
    if dw <= 0 || dh <= 0 {
        return Err("渲染尺寸非法".into());
    }
    let max_dim = max_dim.clamp(256, 8192);
    let scale = (max_dim as f64 / dw.max(dh) as f64).min(1.0);
    let ow = ((dw as f64 * scale).round() as i32).max(1);
    let oh = ((dh as f64 * scale).round() as i32).max(1);
    // 第一遍: 抽样绿通道估曝光 (99.9 分位 -> 0.85)
    let band = 256i32;
    let mut samples: Vec<f32> = Vec::new();
    let (mut r, mut g, mut b) = (vec![0f32; (dw * band) as usize], vec![0f32; (dw * band) as usize], vec![0f32; (dw * band) as usize]);
    let mut y = 0;
    while y < dh {
        let y1 = (y + band).min(dh);
        let n = (dw * (y1 - y)) as usize;
        dng::decode_band_to_planar(bayer, p, y, y1, &mut r[..n], &mut g[..n], &mut b[..n]);
        samples.extend(g[..n].iter().step_by(16).cloned());
        y = y1;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let p999 = if samples.is_empty() { 1.0 } else { samples[((samples.len() as f64 * 0.999) as usize).min(samples.len() - 1)] };
    let exposure = if p999 > 1e-6 { 0.85 / p999 } else { 1.0 };
    // 第二遍: 盒式降采样累积
    let mut acc = vec![0f32; (ow * oh * 3) as usize];
    let mut cnt = vec![0f32; (ow * oh) as usize];
    let mut y = 0;
    while y < dh {
        let y1 = (y + band).min(dh);
        let n = (dw * (y1 - y)) as usize;
        dng::decode_band_to_planar(bayer, p, y, y1, &mut r[..n], &mut g[..n], &mut b[..n]);
        for yy in y..y1 {
            let oy = ((yy as f64 * scale) as i32).min(oh - 1);
            for xx in 0..dw {
                let ox = ((xx as f64 * scale) as i32).min(ow - 1);
                let src = ((yy - y) * dw + xx) as usize;
                let dst = (oy * ow + ox) as usize;
                acc[dst * 3] += r[src];
                acc[dst * 3 + 1] += g[src];
                acc[dst * 3 + 2] += b[src];
                cnt[dst] += 1.0;
            }
        }
        y = y1;
    }
    let mut px = vec![0i32; (ow * oh) as usize];
    for i in 0..px.len() {
        let c = cnt[i].max(1.0);
        let enc = |v: f32| -> i32 {
            let lin = (v / c * exposure).clamp(0.0, 1.0);
            (lin.powf(1.0 / 2.2) * 255.0 + 0.5) as i32
        };
        px[i] = (0xFF << 24) | (enc(acc[i * 3]) << 16) | (enc(acc[i * 3 + 1]) << 8) | enc(acc[i * 3 + 2]);
    }
    Ok(pano::Image { w: ow, h: oh, px })
}

/// 蒙版底图预览: `file=<path> max_dim=<n> out_file=<argb路径>`。
/// 先试 DNG 原生, 再试相机 RAW 直读; 都不行明确报错。
fn job_render_preview(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let path = Path::new(spec.get("file").ok_or("缺 file")?);
    let max_dim = spec.get_i32("max_dim", 1600);
    let out = spec.get("out_file").ok_or("缺 out_file")?;
    // TIFF 预览: 按口径请求解码到线性域再做显示编码 (sRGB OETF),
    // 线性口径中间调更亮、已成像口径还原原值, 界面切换即时可见。
    if spec.get("kind") == Some("tiff") {
        let domain = tiff_domain_spec(spec)?;
        let mut st = crate::tiff::TiffStream::open_with_domain(path, domain)?;
        let (w, h) = (st.width, st.height);
        let step = ((w.max(h) as i32 + max_dim.max(1) - 1) / max_dim.max(1)).max(1) as usize;
        let (ow, oh) = (w.div_ceil(step), h.div_ceil(step));
        let mut px = vec![0i32; ow * oh];
        let (mut r, mut g, mut b, mut m) =
            (vec![0f32; w], vec![0f32; w], vec![0f32; w], vec![0u8; w]);
        let oetf = |v: f32| -> u8 {
            let v = v.clamp(0.0, 1.0);
            let d = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
            (d.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        for oy in 0..oh {
            let y = (oy * step).min(h - 1);
            st.read_band_planes(y, y + 1, &mut r, &mut g, &mut b, &mut m)?;
            for ox in 0..ow {
                let x = (ox * step).min(w - 1);
                px[oy * ow + ox] = if m[x] == 1 {
                    0xFF00_0000u32 as i32
                        | ((oetf(r[x]) as i32) << 16)
                        | ((oetf(g[x]) as i32) << 8)
                        | (oetf(b[x]) as i32)
                } else {
                    0xFF00_0000u32 as i32
                };
            }
        }
        let bytes: Vec<u8> = px.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(out, bytes).map_err(|e| format!("写预览失败: {}", e))?;
        result.set_i64("width", ow as i64);
        result.set_i64("height", oh as i64);
        result.set("tiff_domain_requested", domain.label());
        result.set("tiff_domain_effective", if st.linear { "linear" } else { "srgb" });
        result.set("tiff_domain_rule",
            if domain == crate::tiff::TiffDomain::Auto { st.domain_rule } else { "manual_override" });
        result.set("input_format", &st.describe());
        return Ok(());
    }
    let img = match render_dng_argb(path, max_dim) {
        Ok(img) => img,
        Err(dng_err) => {
            #[cfg(feature = "camraw")]
            {
                render_raw_argb(path, max_dim).map_err(|e| format!("{}; {}", dng_err, e))?
            }
            #[cfg(not(feature = "camraw"))]
            {
                return Err(dng_err);
            }
        }
    };
    let bytes: Vec<u8> = img.px.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(out, bytes).map_err(|e| format!("写预览失败: {}", e))?;
    result.set_i64("width", img.w as i64);
    result.set_i64("height", img.h as i64);
    Ok(())
}

/// 全景拼接: `image=宽,高,argb路径` (多行), 输出 `<out_prefix>.argb`。
/// 全景单张输入 (保持选图顺序): RAW 直读渲染或已解码 ARGB 平面。
#[derive(Debug, PartialEq)]
enum PanoInput {
    Raw(String),
    Argb(i32, i32, String),
}

/// 解析全景输入序: 新口径 pano_input=raw:<路径> / pano_input=argb:<宽>,<高>,<路径>
/// 逐行即选图顺序 (RAW/JPG 混排不打乱相邻重叠关系); 旧口径
/// image_raw 全在 image 之前 (兼容旧 spec, 顺序口径明示于 diag)。
fn pano_inputs(spec: &Spec) -> Result<(Vec<PanoInput>, bool), String> {
    let mut out = Vec::new();
    if let Some(lines) = spec.get("pano_input") {
        for line in lines.lines().filter(|l| !l.is_empty()) {
            if let Some(path) = line.strip_prefix("raw:") {
                out.push(PanoInput::Raw(path.to_string()));
            } else if let Some(rest) = line.strip_prefix("argb:") {
                let mut it = rest.splitn(3, ',');
                let w: i32 = it.next().and_then(|v| v.parse().ok()).ok_or("pano_input 行无效")?;
                let h: i32 = it.next().and_then(|v| v.parse().ok()).ok_or("pano_input 行无效")?;
                let path = it.next().ok_or("pano_input 行无效")?;
                out.push(PanoInput::Argb(w, h, path.to_string()));
            } else {
                return Err("pano_input 行无效".into());
            }
        }
        return Ok((out, true));
    }
    for line in spec.get("image_raw").unwrap_or("").lines().filter(|l| !l.is_empty()) {
        out.push(PanoInput::Raw(line.to_string()));
    }
    for line in spec.get("image").unwrap_or("").lines().filter(|l| !l.is_empty()) {
        let mut it = line.splitn(3, ',');
        let w: i32 = it.next().and_then(|v| v.parse().ok()).ok_or("image 行无效")?;
        let h: i32 = it.next().and_then(|v| v.parse().ok()).ok_or("image 行无效")?;
        let path = it.next().ok_or("image 行无效")?;
        out.push(PanoInput::Argb(w, h, path.to_string()));
    }
    Ok((out, false))
}

fn job_pano(spec: &Spec, result: &mut JobResult, prog: &mut linear::Prog) -> Result<(), String> {
    let out_prefix = spec.get("out_prefix").ok_or("缺 out_prefix")?;
    let (inputs, ordered) = pano_inputs(spec)?;
    let max_dim = spec.get_i32("pano_max_dim", 4096);
    let raw_count = inputs.iter().filter(|i| matches!(i, PanoInput::Raw(_))).count();
    result.set_i64("pano_requested", inputs.len() as i64);
    result.set_i64("pano_raw_inputs", raw_count as i64);
    result.set_i64("pano_max_dim", max_dim as i64);
    result.set("pano_ordered", if ordered { "1" } else { "0" });
    let mut images = Vec::new();
    let mut total = 0usize;
    // 按选图顺序逐张载入: RAW 引擎渲染到长边 pano_max_dim
    // (缺省 4096, 与 JPG 路径同封顶), ARGB 直读平面。
    for input in &inputs {
        if images.len() >= 12 {
            return Err("全景输入过多: 最多 12 张, 合计 1.6 亿像素".into());
        }
        let img = match input {
            PanoInput::Raw(line) => {
                prog(0, 0, &format!("正在渲染第 {} 张 RAW…", images.len() + 1));
                match render_dng_argb(Path::new(line), max_dim) {
                    Ok(img) => img,
                    Err(dng_err) => {
                        #[cfg(feature = "camraw")]
                        {
                            render_raw_argb(Path::new(line), max_dim)
                                .map_err(|e| format!("{}; {}", dng_err, e))?
                        }
                        #[cfg(not(feature = "camraw"))]
                        {
                            return Err(dng_err);
                        }
                    }
                }
            }
            PanoInput::Argb(w, h, path) => {
                let n = checked_image_pixels(*w, *h)?;
                pano::Image { w: *w, h: *h, px: read_i32_plane_file(path, n)? }
            }
        };
        total = total.saturating_add((img.w as usize) * (img.h as usize));
        if total > 160_000_000 {
            return Err("全景输入过多: 最多 12 张, 合计 1.6 亿像素".into());
        }
        images.push(img);
    }
    if images.len() < 2 {
        return Err("全景至少需要 2 张照片".into());
    }
    let max_pixels = spec.get_i32("max_pixels", 24_000_000).clamp(1_000_000, 80_000_000) as usize;
    let out = pano::stitch(&images, max_pixels, spec.get_bool("crop", true), &mut |s| prog(0, 0, s))?;
    let argb = format!("{}.argb", out_prefix);
    let bytes: Vec<u8> = out.px.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(&argb, bytes).map_err(|e| format!("写出全景失败: {}", e))?;
    result.set_i64("pano_effective", images.len() as i64);
    result.set("pano_reason", "");
    result.set("argb_file", &argb);
    result.set_i64("width", out.w as i64);
    result.set_i64("height", out.h as i64);
    let mut sum = format!("全景拼接: {} 张 → {}×{}{}\n", images.len(), out.w, out.h, if out.cropped { " (已裁掉黑边)" } else { "" });
    sum.push_str(&format!("估计焦距: {:.0} px\n", out.focal_px));
    sum.push_str(&format!(
        "pano_requested={} pano_effective={} pano_reason= pano_raw_inputs={} pano_max_dim={} pano_ordered={}\n",
        inputs.len(), images.len(), raw_count, max_dim, if ordered { 1 } else { 0 }
    ));
    for (i, k, count, err) in &out.links {
        sum.push_str(&format!("第 {} 张 ↔ 第 {} 张: 匹配 {} 颗星, 误差 {:.1} px\n", i + 1, k + 1, count, err));
    }
    result.set("summary_b64", &b64_encode(sum.as_bytes()));
    Ok(())
}

fn job_mask_model(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let gray_path = spec.get("gray_file").ok_or("缺 gray_file")?;
    let w = spec.get_i32("width", 0);
    let h = spec.get_i32("height", 0);
    let n = checked_image_pixels(w, h)?;
    let gray = read_f32_plane_file(gray_path, n)?;
    let det = detect(&gray, w, h, DEFAULT_THRESHOLD_COEFF);
    if det.stars.len() < 6 {
        return Err(format!(
            "参考图中检测到的星点太少（{} 颗），无法估计天空范围与对齐。请换一张星点更明显的照片作底图。",
            det.stars.len()
        ));
    }
    let model = skymask::estimate(&det.stars, w, h);
    let model_path = spec.get("model_file").ok_or("缺 model_file")?;
    write_model(Path::new(model_path), &model)?;
    result.set_i64("stars", det.stars.len() as i64);
    result.set_i64("level", det.level as i64);
    result.set("all_sky", if model.all_sky { "1" } else { "0" });
    result.set("median_horizon", &format!("{}", model.median_horizon));
    Ok(())
}

fn job_mask_render(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let model = read_model(Path::new(spec.get("model_file").ok_or("缺 model_file")?))?;
    let w = spec.get_i32("width", model.w);
    let h = spec.get_i32("height", model.h);
    let n = checked_image_pixels(w, h)?;
    if w != model.w || h != model.h {
        return Err("蒙版模型与请求图像尺寸不匹配".into());
    }
    let offset_px = spec.get_i32("offset_px", 0);
    let feather = spec.get_f32("feather", skymask::default_feather(w));
    if !feather.is_finite() || feather < 0.0 {
        return Err("蒙版羽化参数无效".into());
    }
    let mut mask = skymask::rasterize(&model, offset_px, feather);
    if let Some(base_path) = spec.get("base_argb_file") {
        let px = read_i32_plane_file(base_path, n)?;
        skymask::carve_silhouettes(&mut mask, &px, &model, offset_px, feather);
        if skymask::mask_v2_enabled() {
            // v68.28: 预览与堆栈同序同参 —— semantic 全域置信约束 ->
            // guided 最后吸附 (AI 开/关都跑) -> semantic re-clamp。
            // 唯一差异: 预览无多帧 motion 证据 (单张底图), 最终蒙版
            // 还会经 motion 精修, 预览是近似 (result 标注)。
            let mut sem_applied: Option<(Vec<f32>, i32, i32, f32)> = None;
            if let Some(sem_path) = spec.get("semantic_mask_file") {
                let sw = spec.get_i32("semantic_mask_w", 0);
                let sh = spec.get_i32("semantic_mask_h", 0);
                let sweight = spec.get_f32("semantic_weight", skymask::SEMANTIC_WEIGHT_DEFAULT);
                let sem = skymask::load_semantic_prior(sem_path, sw, sh)?;
                skymask::fuse_semantic_prior_v2(
                    &mut mask, &sem, sw, sh, w, h, sweight, Some(&px), None,
                );
                sem_applied = Some((sem, sw, sh, sweight));
            }
            let (gr, geps) = skymask::guided_params();
            skymask::guided_filter_mask(&mut mask, &px, w, h, gr, geps);
            if let Some((sem, sw, sh, sweight)) = &sem_applied {
                skymask::fuse_semantic_prior_v2(
                    &mut mask, sem, *sw, *sh, w, h, *sweight, Some(&px), None,
                );
            }
            result.set("mask_v2", "1");
            result.set("preview_no_motion", "1");
        } else if let Some(sem_path) = spec.get("semantic_mask_file") {
            // SF_MASK_V2=0: v68.27 预览口径 (snap 内 guided + gate 融合
            // + 融合后 guided 双重, weight 默认 0.65)
            let sw = spec.get_i32("semantic_mask_w", 0);
            let sh = spec.get_i32("semantic_mask_h", 0);
            let sweight = spec.get_f32("semantic_weight", 0.65);
            let sem = skymask::load_semantic_prior(sem_path, sw, sh)?;
            skymask::fuse_semantic_prior(&mut mask, &sem, sw, sh, w, h, sweight);
            skymask::guided_filter_mask(&mut mask, &px, w, h, 6, 0.008);
        }
    }
    if let Some(path) = spec.get("mask_paint_file") {
        // 像素级涂抹 (format=2 带符号 alpha) 与堆栈同口径, 最后套用
        // = 手动优先于 AI/DP/guided; weight<1 按比例让回自动。
        let p = skymask::MaskPaint::load_fmt(
            path, spec.get_i32("mask_paint_w", 0), spec.get_i32("mask_paint_h", 0),
            spec.get_i32("mask_paint_format", 1), spec.get_f32("mask_paint_weight", 1.0))?;
        // 批9: 预览与堆栈同口径——横竖方向不一致 (如竖拍帧套横拍涂抹)
        // 不得拉伸套用, 明示忽略, 避免预览有效/成片忽略两张皮。
        if p.fits(w, h) {
            p.apply(&mut mask, 0, w, h);
            result.set_i64("mask_paint_ignored", 0);
        } else {
            result.set_i64("mask_paint_ignored", 1);
        }
        result.set_i64("mask_paint_format", p.format as i64);
    }
    let out_path = spec.get("mask_file").ok_or("缺 mask_file")?;
    let byte_capacity = mask.len().checked_mul(4).ok_or("蒙版输出长度溢出")?;
    let mut bytes = Vec::with_capacity(byte_capacity);
    for v in &mask {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(out_path, bytes).map_err(|e| e.to_string())?;
    result.set_i64("pixels", mask.len() as i64);
    Ok(())
}

fn job_export(spec: &Spec, result: &mut JobResult, png: bool) -> Result<(), String> {
    let w = spec.get_i32("width", 0);
    let h = spec.get_i32("height", 0);
    let paths = [
        PathBuf::from(spec.get("lin16r").ok_or("缺 lin16r")?),
        PathBuf::from(spec.get("lin16g").ok_or("缺 lin16g")?),
        PathBuf::from(spec.get("lin16b").ok_or("缺 lin16b")?),
    ];
    let out = Path::new(spec.get("out_file").ok_or("缺 out_file")?);
    // v3.1.4-diag: 导出编码单独计时, 写本任务 result 的 phase_timing
    let t_exp = std::time::Instant::now();
    let rc = if png {
        writers::write_png16_files(paths, w, h, out, spec.get_bool("linear", true))
    } else {
        writers::write_tiff16_files(paths, w, h, out)
    };
    result.set(
        "phase_timing",
        &format!(
            "导出编码 ({}): {:.1}s",
            if png { "PNG16" } else { "TIFF16" },
            t_exp.elapsed().as_secs_f64()
        ),
    );
    rc
}

fn job_export_fits(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let w = spec.get_i32("width", 0);
    let h = spec.get_i32("height", 0);
    let paths = [
        PathBuf::from(spec.get("lin16r").ok_or("缺 lin16r")?),
        PathBuf::from(spec.get("lin16g").ok_or("缺 lin16g")?),
        PathBuf::from(spec.get("lin16b").ok_or("缺 lin16b")?),
    ];
    let out = Path::new(spec.get("out_file").ok_or("缺 out_file")?);
    let t_exp = std::time::Instant::now();
    let rc = writers::write_fits16_files(paths, w, h, out);
    result.set(
        "phase_timing",
        &format!("导出编码 (FITS16): {:.1}s", t_exp.elapsed().as_secs_f64()),
    );
    rc
}

fn job_export_fits32(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let w = spec.get_i32("width", 0);
    let h = spec.get_i32("height", 0);
    let paths = [
        PathBuf::from(spec.get("lin32r").ok_or("缺 lin32r")?),
        PathBuf::from(spec.get("lin32g").ok_or("缺 lin32g")?),
        PathBuf::from(spec.get("lin32b").ok_or("缺 lin32b")?),
    ];
    let out = Path::new(spec.get("out_file").ok_or("缺 out_file")?);
    let t_exp = std::time::Instant::now();
    let rc = writers::write_fits32_files(paths, w, h, out);
    result.set(
        "phase_timing",
        &format!("导出编码 (FITS32): {:.1}s", t_exp.elapsed().as_secs_f64()),
    );
    rc
}

fn job_export_float(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let w = spec.get_i32("width", 0);
    let h = spec.get_i32("height", 0);
    let paths = [
        PathBuf::from(spec.get("fr").ok_or("缺 fr")?),
        PathBuf::from(spec.get("fg").ok_or("缺 fg")?),
        PathBuf::from(spec.get("fb").ok_or("缺 fb")?),
    ];
    let out = Path::new(spec.get("out_file").ok_or("缺 out_file")?);
    let t_exp = std::time::Instant::now();
    let rc = writers::write_tiff16_float_files(paths, w, h, out);
    result.set(
        "phase_timing",
        &format!("导出编码 (TIFF16-float): {:.1}s", t_exp.elapsed().as_secs_f64()),
    );
    rc
}

/// 重采样核解析 (纯函数, 可单测): 优先级 env SF_INTERP_KERNEL >
/// spec interp_kernel > 旧键 interp_cubic=0/1 (Android 壳现行
/// 下发) > 分模式默认。返回 (实际核, requested 来源明示, note);
/// 无效值回退默认且 note 非空进 summary, 不静默。
fn resolve_interp_kernel(
    env_v: Option<&str>,
    spec_v: Option<&str>,
    cubic_v: Option<&str>,
    default_kernel: crate::aligner::ResampleKernel,
) -> (crate::aligner::ResampleKernel, String, String) {
    use crate::aligner::ResampleKernel;
    fn clean<'a>(v: Option<&'a str>) -> Option<&'a str> {
        v.filter(|x| !x.trim().is_empty())
    }
    if let Some(v) = clean(env_v) {
        return match ResampleKernel::parse(v) {
            Some(k) => (k, format!("env:{v}"), String::new()),
            None => (
                default_kernel,
                format!("env:{v}"),
                format!(
                    "SF_INTERP_KERNEL={v} 无法识别 (bilinear/cubic/lanczos3), 已回退默认 {}",
                    default_kernel.name()
                ),
            ),
        };
    }
    if let Some(v) = clean(spec_v) {
        return match ResampleKernel::parse(v) {
            Some(k) => (k, format!("spec:{v}"), String::new()),
            None => (
                default_kernel,
                format!("spec:{v}"),
                format!(
                    "interp_kernel={v} 无法识别 (bilinear/cubic/lanczos3), 已回退默认 {}",
                    default_kernel.name()
                ),
            ),
        };
    }
    if let Some(v) = cubic_v {
        let k = if v == "1" {
            ResampleKernel::Cubic
        } else {
            ResampleKernel::Bilinear
        };
        return (k, format!("spec:interp_cubic={v}"), String::new());
    }
    (default_kernel, "default".to_string(), String::new())
}

#[cfg(test)]
mod interp_kernel_tests {
    use super::resolve_interp_kernel;
    use crate::aligner::ResampleKernel::*;

    #[test]
    fn priority_env_spec_legacy_default() {
        // env 压 spec 与旧键
        let (k, req, note) = resolve_interp_kernel(Some("lanczos3"), Some("bilinear"), Some("1"), Cubic);
        assert_eq!((k, req.as_str(), note.is_empty()), (Lanczos3, "env:lanczos3", true));
        // spec 压旧键
        let (k, req, _) = resolve_interp_kernel(None, Some("cubic"), Some("0"), Bilinear);
        assert_eq!((k, req.as_str()), (Cubic, "spec:cubic"));
        // 旧键兼容
        let (k, req, _) = resolve_interp_kernel(None, None, Some("1"), Bilinear);
        assert_eq!((k, req.as_str()), (Cubic, "spec:interp_cubic=1"));
        let (k, _, _) = resolve_interp_kernel(None, None, Some("0"), Cubic);
        assert_eq!(k, Bilinear);
        // 默认
        let (k, req, _) = resolve_interp_kernel(None, None, None, Cubic);
        assert_eq!((k, req.as_str()), (Cubic, "default"));
        // 空值视为未设
        let (k, req, _) = resolve_interp_kernel(Some(" "), Some(""), None, Bilinear);
        assert_eq!((k, req.as_str()), (Bilinear, "default"));
    }

    #[test]
    fn invalid_value_falls_back_with_note() {
        let (k, req, note) = resolve_interp_kernel(None, Some("sinc"), None, Cubic);
        assert_eq!(k, Cubic);
        assert_eq!(req, "spec:sinc");
        assert!(note.contains("无法识别") && note.contains("cubic"), "{note}");
        let (k, _, note) = resolve_interp_kernel(Some("x"), Some("lanczos3"), None, Bilinear);
        assert_eq!(k, Bilinear);
        assert!(!note.is_empty());
    }
}

fn lin_options(spec: &Spec) -> LinOptions {
    let mut opt = LinOptions::default();
    opt.mode = spec.get_i32("mode", 0);
    opt.ground_denoise = spec.get_bool("ground_denoise", true); // v68.33 默认开
    opt.remove_gradient = spec.get_bool("remove_gradient", true);
    opt.meteor = spec.get_bool("meteor", true);
    opt.purity = spec.get_bool("purity", true);
    opt.enhance_mode = spec.get_i32("enhance", 1);
    opt.mw_enhance = spec.get_i32("mw", 1);
    opt.sky_flatten = spec.get_bool("sky_flatten", true);
    opt.export_float = spec.get_bool("export_float", false);
    // 静默防线: spec 显式给出时以 spec 为准 (壳恒写 0/1),
    // env 仅 spec 缺键时主机 A/B 用, 防同进程 env 残留串趟。
    opt.export_fits32 = match spec.get("export_fits32") {
        Some(_) => spec.get_bool("export_fits32", false),
        None => std::env::var("SF_EXPORT_FITS32").map(|v| v == "1").unwrap_or(false),
    };
    opt.deepsky = spec.get_bool("tone_deepsky", false)
        || std::env::var("SF_TONE_DEEPSKY").map(|v| v == "1").unwrap_or(false);
    // v68.32 SPCC (opt-in): spcc=1 + spcc_catalog + hint 才启用;
    // 缺包/缺 hint 不启用 (界面须先解包 assets 星表并填 hint)。
    opt.spcc_requested = spec.get_bool("spcc_requested", false) || spec.get_bool("spcc", false);
    if let Some(reason) = spec.get("spcc_unavailable") {
        // 壳层已判定未启用 (missing_hint/invalid_hint/catalog_unavailable):
        // 透传原因码进 summary/diag, 成片不校准但必须明示。
        let msg = match reason {
            "missing_hint" => "SPCC 已开启但目标中心 RA/Dec 为空, 未做星色校准",
            "invalid_hint" => "SPCC 目标中心 RA/Dec 无效, 未做星色校准",
            "catalog_unavailable" => "SPCC 星表包不可用 (解包/校验失败), 未做星色校准",
            _ => "SPCC 未启用, 未做星色校准",
        };
        opt.spcc_unavailable = Some(msg.to_string());
        opt.spcc_unavailable_reason = reason.to_string();
    } else if spec.get_bool("spcc", false) {
        let cat = spec.get("spcc_catalog").filter(|v| !v.trim().is_empty());
        let ra_raw = spec.get("spcc_hint_ra").filter(|v| !v.trim().is_empty());
        let dec_raw = spec.get("spcc_hint_dec").filter(|v| !v.trim().is_empty());
        let ra = ra_raw.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        let dec = dec_raw.and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        if let (Some(cat), Some(ra), Some(dec)) = (cat, ra, dec) {
            opt.spcc = Some(crate::spcc::SpccCfg {
                catalog_path: cat.to_string(),
                hint_ra: ra,
                hint_dec: dec,
                radius_deg: spec.get_f32("spcc_radius", 4.5) as f64,
                g_max: spec.get_f32("spcc_g_max", 11.0),
            });
        } else {
            // 请求了却缺件/无效: 区分原因码, 摘要明示未校准。
            let (reason, msg) = if ra_raw.is_none() || dec_raw.is_none() {
                ("missing_hint", "SPCC 已开启但目标中心 RA/Dec 为空, 未做星色校准")
            } else if ra.is_none() || dec.is_none() {
                ("invalid_hint", "SPCC 目标中心 RA/Dec 无效, 未做星色校准")
            } else {
                ("catalog_unavailable", "SPCC 星表包路径缺失, 未做星色校准")
            };
            opt.spcc_unavailable = Some(msg.to_string());
            opt.spcc_unavailable_reason = reason.to_string();
        }
    } else if opt.spcc_requested {
        opt.spcc_unavailable = Some("SPCC 已开启但未下发星表包/hint, 未做星色校准".to_string());
        opt.spcc_unavailable_reason = "missing_hint".to_string();
    }
    // 直给增益 (主机 A/B / 已标定复用): spcc_gain_r/b -> 调性链 env
    for (key, env_name) in [("spcc_gain_r", "SF_SPCC_GAIN_R"), ("spcc_gain_b", "SF_SPCC_GAIN_B")] {
        match spec.get(key) {
            Some(v) => std::env::set_var(env_name, v),
            None => std::env::remove_var(env_name),
        }
    }
    opt.horizon_offset_frac = spec.get_f32("horizon_offset", 0.0);
    if let Some(path) = spec.get("mask_paint_file") {
        // mask_paint_format=2 像素级带符号 alpha 平面 (默认 1 旧网格);
        // mask_paint_weight 手动融合权重 (默认 1 手动优先)。
        let p = skymask::MaskPaint::load_fmt(
            path, spec.get_i32("mask_paint_w", 0), spec.get_i32("mask_paint_h", 0),
            spec.get_i32("mask_paint_format", 1), spec.get_f32("mask_paint_weight", 1.0));
        opt.mask_paint = p.ok().map(std::sync::Arc::new);
    }
    // R58: 读取端侧 AI 语义分割天空概率图，正式堆栈与预览使用同一套融合先验。
    if let Some(sem_path) = spec.get("semantic_mask_file") {
        let sw = spec.get_i32("semantic_mask_w", 0);
        let sh = spec.get_i32("semantic_mask_h", 0);
        // v68.28: weight 默认全链统一 0.35; SF_MASK_V2=0 保旧默认 0.55 逐字节
        let sweight = spec.get_f32(
            "semantic_weight",
            if skymask::mask_v2_enabled() { skymask::SEMANTIC_WEIGHT_DEFAULT } else { 0.55 },
        ).clamp(0.0, 1.0);
        if let Ok(sem) = skymask::load_semantic_prior(sem_path, sw, sh) {
            opt.semantic_mask = Some((std::sync::Arc::new(sem), sw, sh, sweight));
        }
    }
    opt.hot_filter = spec.get_bool("hot_filter", true);
    opt.clip_reconstruct = spec.get_bool("clip_reconstruct", true);
    opt.spike_clean = spec.get_bool("spike_clean", true);
    opt.gradient_level = spec.get_i32("gradient_level", 1).clamp(0, 2);
    // 背景梯度提取默认关; spec 显式为准, env 仅缺键时主机 A/B。
    opt.bg_extract = match spec.get("bg_extract") {
        Some(_) => spec.get_bool("bg_extract", false),
        None => std::env::var("SF_BG_EXTRACT").map(|v| v == "1").unwrap_or(false),
    };
    opt.denoise_level = spec.get_i32("denoise_level", 0).clamp(0, 2); // v68.24 默认轻档
    // 缩星候选默认关; starless 文件由 noX 提供方下发, 缺失时
    // effective=0 reason=no_starless 明示, 不静默劣化。
    opt.star_shrink_nox = spec.get_bool("star_shrink_nox", false);
    opt.star_shrink_s1exceed = spec.get_bool("star_shrink_s1exceed", false);
    // S1 provider 串白名单透传 (非法值丢弃回 none, 防 diag 污染)
    opt.s1exceed_provider = match spec.get("s1exceed_provider") {
        Some(p @ "ncnn_full25_fp16") => p.to_string(),
        _ => String::new(),
    };
    opt.star_shrink_starless_file = spec.get("star_shrink_starless_file").map(|s| s.to_string());
    // 可选包 provider diag 透传 (reason 白名单, 非法值丢弃
    // 回落 no_starless, 不让外部字符串污染 diag 口径)
    opt.star_shrink_provider_reason = match spec.get("star_shrink_provider_reason") {
        Some(r @ ("no_model_pack" | "model_pack_unreadable"
            | "model_pack_incompatible" | "inference_failed")) => r.to_string(),
        _ => String::new(),
    };
    opt.star_shrink_pack_version =
        spec.get("star_shrink_pack_version").unwrap_or("").to_string();
    opt.star_shrink_model_sha256 =
        spec.get("star_shrink_model_sha256").unwrap_or("").to_string();
    opt.star_shrink_tiles = spec.get_i32("star_shrink_tiles", 0).max(0) as i64;
    opt.star_shrink_infer_wall_ms =
        spec.get_i32("star_shrink_infer_wall_ms", 0).max(0) as i64;
    // AI 降噪候选默认关; mi li 材料缺失时 provider reason
    // no_model 明示, sigma 原值缺失不静默替代。
    opt.ai_denoise = spec.get_bool("ai_denoise", false);
    opt.ai_denoise_denoised_file =
        spec.get("ai_denoise_denoised_file").map(|s| s.to_string());
    opt.ai_denoise_sigma = spec.get_f32("ai_denoise_sigma", 0.0);
    opt.ai_denoise_sigma_raw = spec.get_f32("ai_denoise_sigma_raw", 0.0);
    opt.ai_denoise_sigma_cap_hit =
        spec.get_bool("ai_denoise_sigma_cap_hit", false);
    opt.ai_denoise_provider_reason = match spec.get("ai_denoise_provider_reason") {
        Some(r @ ("no_model" | "sigma_missing" | "sigma_domain_mismatch" | "scene_landscape"
            | "inference_failed")) => r.to_string(),
        _ => String::new(),
    };
    opt.ai_denoise_aggregation = match spec.get("ai_denoise_aggregation") {
        Some(a @ ("global_scalar" | "per_channel")) => a.to_string(),
        _ => String::new(),
    };
    opt.meteor_star_veto = spec.get_bool("meteor_star_veto", true);
    opt.meteor_sky_strict = spec.get_bool("meteor_sky_strict", true);
    opt.meteor_enhance = std::env::var("SF_METEOR_ENHANCE").ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| spec.get_i32("meteor_enhance", 0)).clamp(0, 2);
    opt.refine_centroid = spec.get_bool("refine_centroid", true);
    opt.chroma_manage = spec.get_bool("chroma_manage", true);
    // 逐帧低频色度归一化默认关 (spec chroma_frame=1 可开): v3.1.4
    // 25 帧验收实测 (§25) — 开启时 D1/D5 的 4–32px 色斑多格上升
    // (触色斑硬门), 其浮点域色度高频收益被导出量化地板掩盖;
    // 堆栈域色度收缩 (chroma_stack) 默认开, 是本版的治理主力。
    opt.chroma_frame = spec.get_bool("chroma_frame", false);
    if std::env::var("SF_CHROMA_STACK").map(|v| v == "0").unwrap_or(false) {
        opt.chroma_stack = false;
    }
    if std::env::var("SF_CHROMA_FRAME").map(|v| v == "1").unwrap_or(false) {
        opt.chroma_frame = true;
    }
    if std::env::var("SF_CHROMA_FRAME").map(|v| v == "0").unwrap_or(false) {
        opt.chroma_frame = false;
    }
    opt.corr_grid = spec.get_bool("corr_grid", false);
    opt.trail_fade = spec.get_i32("trail_fade", 0);
    opt.trail_growth = spec.get_bool("trail_growth", false);
    opt.trail_gap_fill = spec.get_i32("trail_gap_fill", 0).clamp(0, 3);
    opt.clip_chroma_guard = spec.get_bool("clip_chroma_guard", true);
    // 手动排除区: excl_disc=fx,fy,fr (归一化, 可多行); excl_aspect = 预览 宽/高
    if let Some(v) = spec.get("excl_disc") {
        for line in v.lines() {
            let p: Vec<f32> = line.split(',').filter_map(|t| t.trim().parse().ok()).collect();
            if p.len() == 3 && p[2] > 0.0 {
                opt.exclude_norm.push((p[0], p[1], p[2]));
            }
        }
    }
    opt.exclude_aspect = spec.get("excl_aspect").and_then(|s| s.trim().parse().ok()).unwrap_or(0.0);
    // 重采样核三态 (审计 Phase2/3 第3项): 优先级与默认策略
    // 见 resolve_interp_kernel; v70 策略 A (用户拍板): 深空档
    // (mode=1 且 tone_deepsky 开, 含纯天空深空档) 默认 Lanczos3
    // (全量验证 lap/prom40 四组胜 cubic, 代价 warp 2.89x cubic/
    // 叠加段 +16~18%/hp +2~5%); 地景与纯天空非深空档 Bilinear
    // (锚逐字节不变); cubic 保留 spec/env 可选。
    {
        use crate::aligner::ResampleKernel;
        let default_kernel = if opt.mode == 1 && opt.deepsky {
            ResampleKernel::Lanczos3
        } else {
            ResampleKernel::Bilinear
        };
        let (kernel, requested, note) = resolve_interp_kernel(
            std::env::var("SF_INTERP_KERNEL").ok().as_deref(),
            spec.get("interp_kernel"),
            spec.get("interp_cubic"),
            default_kernel,
        );
        opt.interp_kernel = kernel;
        opt.interp_kernel_requested = requested;
        opt.interp_kernel_note = note;
    }
    // v68.45 深空 drizzle: spec drizzle_scale=1.5/2.0 (0/1 关,
    // 默认关逐字节不变) + drizzle_pixfrac (默认 0.8, 钳 0.3..1)。
    // env SF_DRIZZLE_SCALE/SF_DRIZZLE_PIXFRAC 覆盖 (主机 A/B)。
    opt.drizzle_scale = spec.get_f32("drizzle_scale", 0.0);
    if spec.get("drizzle_scale").is_none() {
        if let Ok(v) = std::env::var("SF_DRIZZLE_SCALE") {
            if let Ok(x) = v.trim().parse::<f32>() {
                opt.drizzle_scale = x;
            }
        }
    }
    opt.drizzle_pixfrac = spec.get_f32("drizzle_pixfrac", 0.8).clamp(0.3, 1.0);
    if spec.get("drizzle_pixfrac").is_none() {
        if let Ok(v) = std::env::var("SF_DRIZZLE_PIXFRAC") {
            if let Ok(x) = v.trim().parse::<f32>() {
                opt.drizzle_pixfrac = x.clamp(0.3, 1.0);
            }
        }
    }
    // drizzle 核替代 warp 重采样: interp_kernel 在 drizzle 下无作用
    // (核样本不走 warp), 保持原值供摘要/指纹区分, 不静默改参。
    // 彩噪: 色度收缩档位 0..3 (0 = 现行基线) / 单通道彩点抑制。
    opt.chroma_nr = spec.get_i32("chroma_nr", 0).clamp(0, 3);
    // 帧质量: 剔帧 / 加权 / 逐帧背景归一化 (均默认关; 质量报告始终只读输出)。
    opt.quality_reject = spec.get_bool("q_reject", false);
    opt.quality_weight = spec.get_bool("q_weight", false);
    // 筛片评分: 默认开只明示不自动删帧; screen_apply=1 应用降权/排除;
    // 名单逗号分隔帧序 (protect=流星帧免疫, exclude=一键排除, undo=撤销)。
    opt.screen = spec.get_bool("screen", true);
    opt.screen_apply = spec.get_bool("screen_apply", false);
    opt.screen_downweight_score = spec.get_f32("screen_downweight_score", 0.0);
    opt.screen_exclude_score = spec.get_f32("screen_exclude_score", 0.0);
    let parse_idx = |k: &str| -> Vec<i32> {
        spec.get(k).map(|v| v.split(',').filter_map(|t| t.trim().parse::<i32>().ok()).filter(|i| *i >= 0).collect()).unwrap_or_default()
    };
    opt.screen_protect = parse_idx("screen_protect");
    opt.screen_exclude = parse_idx("screen_exclude");
    opt.screen_undo = parse_idx("screen_undo");
    // 筛片 history 基线: spec 显式给值才请求; 非数字/非有限/负数
    // 记 invalid 明示 (旧版无此键, 写了静默忽略且 diag 无三元组)。
    if let Some(raw) = spec.get("screen_history_score") {
        match raw.trim().parse::<f32>() {
            Ok(v) if v.is_finite() && v >= 0.0 => opt.screen_history_score = v,
            _ => opt.screen_history_invalid = true,
        }
    }
    // R57: 默认开启逐帧天空背景归一化 (norm_bg=0 可关闭)，消除大漂移晚拍帧边缘竖直拼缝。
    opt.normalize_bg = spec.get_bool("norm_bg", true);
    opt.exposure_match = spec.get_bool("exposure_match", false);
    // 部分冻结 + HDR 包围 (默认关): spec 键 partial_mode/partial_mask_*/
    // partial_rect/hdr; env SF_PARTIAL_MODE/SF_PARTIAL_RECT/SF_HDR 覆盖
    // (主机 A/B 口径, 与 SF_CHROMA_* 同例)。
    opt.partial_mode = spec.get_i32("partial_mode", 0).clamp(0, 2);
    if spec.get("partial_mode").is_none() {
        if let Ok(v) = std::env::var("SF_PARTIAL_MODE") {
            if let Ok(m) = v.trim().parse::<i32>() {
                opt.partial_mode = m.clamp(0, 2);
            }
        }
    }
    if let Some(path) = spec.get("partial_mask_file") {
        // 部分冻结选区复用同一涂抹平面 (含像素级 format=2)。
        let p = skymask::MaskPaint::load_fmt(
            path, spec.get_i32("partial_mask_w", 0), spec.get_i32("partial_mask_h", 0),
            spec.get_i32("partial_mask_format", 1), spec.get_f32("partial_mask_weight", 1.0));
        opt.partial_mask = p.ok().map(std::sync::Arc::new);
    }
    let rect_text = std::env::var("SF_PARTIAL_RECT").ok()
        .or_else(|| spec.get("partial_rect").map(|v| v.to_string()));
    if let Some(v) = rect_text {
        let p: Vec<f32> = v.split(',').filter_map(|t| t.trim().parse().ok()).collect();
        if p.len() == 4 && p.iter().all(|x| x.is_finite()) {
            opt.partial_rect = Some([p[0], p[1], p[2], p[3]]);
        }
    }
    opt.hdr_bracket = spec.get_bool("hdr", false);
    if spec.get("hdr").is_none() {
        if let Ok(v) = std::env::var("SF_HDR") {
            opt.hdr_bracket = v == "1";
        }
    }
    // 逐帧 EXIF 有效曝光 EV 注入 (逗号分隔, 空段=未知): 壳层已读
    // EXIF 时经此传入; 缺省时 job_stack 对 raw/dng/fits 文件头自动读。
    if let Some(v) = spec.get("frame_ev") {
        opt.frame_ev = v.split(',')
            .map(|s| s.trim().parse::<f64>().ok().filter(|x| x.is_finite()))
            .collect();
    }
    // v3.1.5 逐帧并行 worker 数 (0 = 自动; 1 = 强制单线程)。
    // 环境变量 SF_THREADS 优先于 spec (见 linear::par_threads)。
    opt.threads = spec.get_i32("threads", 0);
    // v3.1.6 线四: 解码+检测段专用 worker 数 (0 = 跟随 threads)。
    opt.threads_decode = spec.get_i32("threads_decode", 0);
    // v3.1.6 线三: 自检开关 (默认开; selfcheck=0 关)。
    opt.selfcheck = spec.get_i32("selfcheck", 1) != 0;
    opt.fast = spec.get_i32("fast", 0) != 0;
    if opt.fast {
        opt.selfcheck = false;
    }
    if let Some(td) = spec.get("temp_dir") {
        opt.temp_dir = PathBuf::from(td);
    }
    // Enable engine-level resume only when the complete identity tuple is present.
    // job_stack validates the identity file before constructing LinOptions.
    if let (Some(dir), Some(source), Some(request)) = (
        spec.get("checkpoint_dir"),
        spec.get("checkpoint_source_fingerprint"),
        spec.get("checkpoint_request_fingerprint"),
    ) {
        opt.checkpoint_dir = Some(PathBuf::from(dir));
        opt.checkpoint_fingerprint = format!("{}:{}", source, request);
    }
    // 彗星对齐逐帧预平移: spec frame_offsets=dx,dy;dx,dy;...
    // 环境变量 SF_FRAME_OFFSETS 同格式兜底 (主机 A/B)。解析失败
    // 的段跳过; 全空 = 关, 既有路径不变。
    let offsets_text = spec.get("frame_offsets").map(|v| v.to_string())
        .or_else(|| std::env::var("SF_FRAME_OFFSETS").ok());
    if let Some(text) = offsets_text {
        opt.frame_offsets = text.split(';').filter_map(|seg| {
            let (a, b) = seg.trim().split_once(',')?;
            Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
        }).collect();
    }
    if let Some(names) = spec.get("names_b64") {
        opt.display_names = names
            .split(',')
            .map(|s| String::from_utf8_lossy(&b64_decode(s)).to_string())
            .collect();
    }
    opt
}

/// 检查点身份校验的失败分类: `Invalid` = 身份/参数不一致 (必须拒绝, 不能静默继续);
/// `Io` = 文件系统环境问题 (权限、空间等), 此时只是“断点续算不可用”, 主任务照常运行。
#[derive(Debug)]
enum IdentityError {
    Invalid(String),
    Io(String),
    /// 目录里是**另一个任务/另一批源文件**的旧检查点 (任务编号被复用、或上次异常退出后遗留)。
    /// 这不是错误: 旧检查点对本任务毫无用处, 清掉后按新任务从头开始。
    Stale(String),
}

impl From<&str> for IdentityError {
    fn from(s: &str) -> Self {
        IdentityError::Invalid(s.to_string())
    }
}

impl From<String> for IdentityError {
    fn from(s: String) -> Self {
        IdentityError::Invalid(s)
    }
}

impl IdentityError {
    #[cfg(test)]
    fn into_message(self) -> String {
        match self {
            IdentityError::Invalid(m) | IdentityError::Io(m) | IdentityError::Stale(m) => m,
        }
    }
}

/// 以“不覆盖已存在目标”的语义发布文件。优先硬链接 (原子且不会替换并发创建的目标);
/// Android 上应用私有目录的 link() 会被 SELinux 拒绝 (EACCES, v67.4 真机日志: “提交检查点身份失败：
/// Permission denied (os error 13)”), 此时回退为 rename —— 同样原子, 内容始终完整。
/// 回退路径在“目标已不存在”的检查与 rename 之间有极小竞态窗口; 可接受, 因为同一任务目录
/// 只会被一个引擎任务写入, 且检查点日志自带指纹校验 (linear_checkpoint_bundle::load_generation)。
fn publish_no_replace(
    temp: &Path,
    dest: &Path,
    link: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match link(temp, dest) {
        Ok(()) => std::fs::remove_file(temp),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            if std::fs::symlink_metadata(dest).is_ok() {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
            std::fs::rename(temp, dest)
        }
    }
}

#[cfg(test)]
fn validate_checkpoint_identity(spec: &Spec) -> Result<Option<String>, String> {
    check_identity(spec).map_err(IdentityError::into_message)
}

fn check_identity(spec: &Spec) -> Result<Option<String>, IdentityError> {
    use IdentityError::{Invalid, Io};
    let task = match spec.get("checkpoint_task_id") {
        Some(value) => value.parse::<i64>().map_err(|_| "检查点任务 ID 无效")?,
        None => return Ok(None),
    };
    if task < 0 { return Err("检查点任务 ID 不能为负数".into()); }
    let source = spec.get("checkpoint_source_fingerprint").ok_or("缺少源内容指纹")?;
    let request = spec.get("checkpoint_request_fingerprint").ok_or("缺少请求指纹")?;
    let valid_hash = |v: &str| v.len() == 64 && v.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid_hash(source) || !valid_hash(request) {
        return Err("检查点身份指纹格式无效".into());
    }
    let dir = Path::new(spec.get("checkpoint_dir").ok_or("缺少检查点目录")?);
    if dir.as_os_str().is_empty() { return Err("检查点目录为空".into()); }
    std::fs::create_dir_all(dir).map_err(|e| Io(format!("创建检查点身份目录失败：{}", e)))?;
    let dir_meta = std::fs::symlink_metadata(dir).map_err(|e| Io(format!("检查检查点身份目录失败：{}", e)))?;
    if !dir_meta.file_type().is_dir() { return Err("检查点身份目录不是普通目录".into()); }
    let meta = dir.join("identity.v1");
    let expected = format!("STARSTACK-CHECKPOINT-IDENTITY\n1\n{}\n{}\n{}\n", task, request, source);
    let mismatch = || Invalid("现有检查点身份与当前任务或源文件不一致，拒绝复用".to_string());
    match std::fs::symlink_metadata(&meta) {
        Ok(md) => {
            if !md.file_type().is_file() { return Err("检查点身份文件不是普通文件".into()); }
            let actual = std::fs::read_to_string(&meta).map_err(|e| Io(format!("读取检查点身份失败：{}", e)))?;
            if actual != expected {
                return Err(IdentityError::Stale("目录里是另一个任务或另一批源文件的旧检查点".to_string()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos()).unwrap_or(0);
            let temp = dir.join(format!("identity.v1.{}.{}.part", std::process::id(), nonce));
            let write_result = (|| -> Result<(), IdentityError> {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)
                    .map_err(|e| Io(format!("创建检查点身份临时文件失败：{}", e)))?;
                file.write_all(expected.as_bytes()).map_err(|e| Io(format!("写入检查点身份失败：{}", e)))?;
                file.sync_all().map_err(|e| Io(format!("同步检查点身份失败：{}", e)))?;
                match publish_no_replace(&temp, &meta, &|a, b| std::fs::hard_link(a, b)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        // 并发写入者先一步提交: 内容一致则等同成功, 否则拒绝复用。
                        let actual = std::fs::read_to_string(&meta)
                            .map_err(|e| Io(format!("读取检查点身份失败：{}", e)))?;
                        if actual != expected { return Err(mismatch()); }
                    }
                    Err(e) => return Err(Io(format!("提交检查点身份失败：{}", e))),
                }
                if let Ok(directory) = std::fs::File::open(dir) { let _ = directory.sync_all(); }
                Ok(())
            })();
            if temp.exists() { let _ = std::fs::remove_file(&temp); }
            write_result?;
        }
        Err(e) => return Err(Io(format!("检查检查点身份文件失败：{}", e))),
    }
    Ok(Some(format!("task={} source={}", task, &source[..16])))
}

/// 相邻帧拍摄间隔说明 (按引擎帧序)。读不到时间的帧跳过; 全读不到则返回空串。
fn capture_gap_note(paths: &[PathBuf], names: &[String]) -> String {
    let times: Vec<Option<f64>> = paths.iter().map(|p| dng::read_capture_secs(p)).collect();
    gap_note_from_times(&times, names)
}

fn gap_note_from_times(times: &[Option<f64>], names: &[String]) -> String {
    let mut gaps: Vec<(usize, f64)> = Vec::new(); // (后一帧的帧序, 间隔秒)
    let mut prev: Option<(usize, f64)> = None;
    for (i, t) in times.iter().enumerate() {
        if let Some(t) = *t {
            if let Some((_, pt)) = prev {
                gaps.push((i, t - pt));
            }
            prev = Some((i, t));
        }
    }
    if gaps.is_empty() {
        return String::new();
    }
    let label = |i: usize| names.get(i).cloned().unwrap_or_else(|| format!("帧序 {}", i));
    let line: Vec<String> = gaps.iter().map(|(_, g)| format!("{:+.1}", g)).collect();
    let mut out = format!("拍摄时间间隔 (按引擎帧序相邻, 秒): {}\n", line.join(" "));
    if gaps.iter().any(|(_, g)| *g < 0.0) {
        out.push_str("  [提示] 帧序与拍摄先后不一致 (出现负间隔), 对齐按帧序链式传递时可能多绕路。\n");
    }
    let mut abs: Vec<f64> = gaps.iter().map(|(_, g)| g.abs()).collect();
    abs.sort_by(|a, b| a.total_cmp(b));
    let med = abs[abs.len() / 2];
    if med > 0.0 && abs.len() >= 3 {
        for (i, g) in &gaps {
            if g.abs() > 2.0 * med && g.abs() >= med + 3.0 {
                out.push_str(&format!(
                    "  [提示] {} 与前一张相隔 {:.0} 秒, 是中位间隔 {:.0} 秒的 {:.1} 倍——两者之间可能缺了照片, 链式对齐的相邻重叠变少。\n",
                    label(*i), g.abs(), med, g.abs() / med
                ));
            }
        }
    }
    out
}

/// 清理遗留的旧检查点目录。只在路径含 `starstack_checkpoints` 这一级 (应用约定的检查点根)
/// 且目标是普通目录 (非符号链接) 时才删; 否则拒绝删除, 由调用方降级为"本次不续算"。
fn reset_stale_checkpoint_dir(dir: &Path) -> Result<(), String> {
    let in_root = dir.components().any(|c| c.as_os_str() == "starstack_checkpoints");
    if !in_root {
        return Err("检查点目录不在应用约定的检查点根目录下，未清理".to_string());
    }
    let md = std::fs::symlink_metadata(dir).map_err(|e| format!("检查旧检查点目录失败：{}", e))?;
    if !md.file_type().is_dir() {
        return Err("旧检查点目录不是普通目录，未清理".to_string());
    }
    std::fs::remove_dir_all(dir).map_err(|e| format!("清理旧检查点失败：{}", e))
}

/// `check_identity` + 旧检查点自动清理。返回 (身份串, 说明)。说明非空表示发生过清理。
fn check_identity_or_reset(spec: &Spec) -> Result<(Option<String>, String), IdentityError> {
    match check_identity(spec) {
        Ok(v) => Ok((v, String::new())),
        Err(IdentityError::Stale(why)) => {
            let dir = Path::new(spec.get("checkpoint_dir").unwrap_or(""));
            match reset_stale_checkpoint_dir(dir) {
                Ok(()) => {
                    let v = check_identity(spec)?;
                    Ok((v, format!("已清理上一个任务遗留的检查点（{}），本次从头开始。\n", why)))
                }
                Err(m) => Err(IdentityError::Io(format!("{}；{}", why, m))),
            }
        }
        Err(e) => Err(e),
    }
}

/// FITS 头 EXPTIME -> 有效曝光 EV (log2 秒; FITS 无 ISO/光圈口径,
/// 同组同相机时增益比只差曝光秒)。只扫前两个 2880 头块。
fn fits_exptime_ev(path: &Path) -> Option<f64> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 5760];
    let n = f.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    for card in text.as_bytes().chunks(80) {
        let c = String::from_utf8_lossy(card);
        if c.starts_with("EXPTIME") {
            let v: f64 = c[8..].trim_start_matches(['=', ' '])
                .split('/').next()?.trim().parse().ok()?;
            if v > 0.0 && v.is_finite() {
                return Some(v.log2());
            }
            return None;
        }
        if c.starts_with("END     ") {
            break;
        }
    }
    None
}

fn job_stack(spec: &Spec, result: &mut JobResult, prog: JobProg) -> Result<(), String> {
    let engine = spec.get("engine").unwrap_or("linear");
    let out_prefix = spec.get("out_prefix").ok_or("缺 out_prefix")?.to_string();
    // 批11 空选/单帧边界: 与界面 ModeStartRules 同门 (>=2)。
    // 此前空选误报「DNG 帧列表为空」, 星轨单帧假成功 valid=1。
    if spec.frames.len() < 2 {
        return Err(format!(
            "堆栈至少需要 2 帧（当前 {} 帧）", spec.frames.len()));
    }
    // 旧壳对 JPG/PNG 传 engine=8bit: 已并入线性管线 (帧种类为 argb)
    let _ = engine;
    // 身份不一致 → 报错; 仅文件系统环境问题 → 断点续算不可用, 主任务照常运行并如实告知。
    let mut checkpoint_ok = true;
    let mut ckpt_note = String::new();
    let checkpoint_identity = match check_identity_or_reset(spec) {
        Ok((v, note)) => {
            ckpt_note = note;
            v
        }
        Err(IdentityError::Invalid(m)) => return Err(m),
        // Stale 已在 check_identity_or_reset 内处理; 若仍出现, 按"不可用"降级
        Err(IdentityError::Io(m)) | Err(IdentityError::Stale(m)) => {
            checkpoint_ok = false;
            result.set("checkpoint_unavailable_b64", &b64_encode(m.as_bytes()));
            None
        }
    };
    if !ckpt_note.is_empty() {
        result.set("checkpoint_reset_b64", &b64_encode(ckpt_note.as_bytes()));
    }
    if let Some(identity) = checkpoint_identity.as_deref() {
        result.set("checkpoint_identity", identity);
    }
    let mut opt = lin_options(spec);
    // HDR 增益真值: spec 未注入 frame_ev 时读文件头 EXIF/EXPTIME
    // (argb 已成像帧无 EXIF 通道, 留 None 走星流量估计并在摘要明示)。
    if opt.hdr_bracket && opt.frame_ev.is_empty() {
        opt.frame_ev = spec.frames.iter().map(|(kind, path)| {
            let k = kind.split('@').next().unwrap_or(kind.as_str());
            match k {
                "raw" | "dng" => dng::read_exposure_ev(Path::new(path)),
                "fits" => fits_exptime_ev(Path::new(path)),
                _ => None,
            }
        }).collect();
    }
    if !checkpoint_ok {
        opt.checkpoint_dir = None;
        opt.checkpoint_fingerprint.clear();
    }
    let w_spec = spec.get_i32("width", 0);
    let h_spec = spec.get_i32("height", 0);
    // 构建帧源
    let kinds: Vec<&str> = spec.frames.iter()
        .map(|(k, _)| k.split('@').next().unwrap_or(k.as_str())).collect();
    let all_dng = kinds.iter().all(|k| *k == "dng");
    let all_argb = kinds.iter().all(|k| *k == "argb");
    let all_f16 = kinds.iter().all(|k| *k == "f16");
    let all_fits = !kinds.is_empty() && kinds.iter().all(|k| *k == "fits");
    let all_tiff = !kinds.is_empty() && kinds.iter().all(|k| *k == "tiff");
    // 相机 RAW 直读: frame=raw:<path> (NEF/CR3/ARW/RAF/ORF/RW2/PEF...)
    let all_raw = !kinds.is_empty() && kinds.iter().all(|k| *k == "raw");
    // 第二梯队 6: RAW/DNG/JPG 混合帧组统一线性管线 (MixedSource
    // 逐帧尺寸/方向归一), 混选不再报错。FITS 仍须整组 (线性科学
    // 数据与已成像帧色域/位深口径不同, 混入无物理意义)。
    if kinds.iter().any(|k| *k == "fits") && !all_fits {
        return Err("FITS 须整组使用，不能与 RAW/DNG/JPG 混合；请分组处理。".into());
    }
    if kinds.iter().any(|k| *k == "tiff") && !all_tiff {
        return Err("TIFF 须整组使用，不能与 RAW/DNG/JPG/FITS 混合；请分组处理。".into());
    }
    // diag: 输入格式/位深明示 (首帧 describe, 整组同口径已校验)
    if all_fits {
        if let Ok(meta) = crate::fits::FitsStream::open(Path::new(&spec.frames[0].1)) {
            result.set("input_format", &meta.describe());
        }
    } else if all_tiff {
        // TIFF 口径 requested/effective/依据恒写 diag, 不靠缺键猜:
        // Siril 线性 TIFF16 挂 sRGB ICC, 判定依据必须可对账。
        let domain = tiff_domain_spec(spec)?;
        if let Ok(meta) = crate::tiff::TiffStream::open_with_domain(
            Path::new(&spec.frames[0].1), domain) {
            result.set("input_format", &meta.describe());
            result.set("tiff_domain_requested", domain.label());
            result.set("tiff_domain_effective",
                if meta.linear { "linear" } else { "srgb" });
            result.set("tiff_domain_rule",
                if domain == crate::tiff::TiffDomain::Auto {
                    meta.domain_rule
                } else {
                    "manual_override"
                });
            if !meta.software.is_empty() {
                let sw: String = meta.software.chars()
                    .filter(|c| *c != '\n' && *c != '=').collect();
                result.set("tiff_software", &sw);
            }
        }
    }
    // 校准帧: 亮场含 DNG/相机 RAW 时生效 (混合组中 JPG 帧同样在
    // 线性域受平场/主暗场校正, 摘要注明为近似); 纯 JPG/FITS 组
    // 带校准键明确报错, 不静默忽略用户显式选择的帧。
    let has_raw_light = kinds.iter().any(|k| *k == "dng" || *k == "raw");
    if !has_raw_light
        && (!calib_list(spec, "calib_dark").is_empty()
            || !calib_list(spec, "calib_bias").is_empty()
            || !calib_list(spec, "calib_flat").is_empty())
    {
        return Err("校准帧（暗场/偏置/平场）需要亮场含 DNG 或相机 RAW；当前帧组为纯 JPG/PNG/FITS/TIFF，校准无法生效。请去掉校准帧，或加入 RAW 亮场。".into());
    }
    // 深空主暗场全量相减 (opt-in): spec dark_subtract=1 或 env
    // SF_DARK_SUBTRACT=1; env =0 强制关 (A/B 回旧语义)。默认关 =
    // 既有语义 (暗/偏置只做坏点修补、平场粗网格) 逐字节不变。
    let dark_subtract = match std::env::var("SF_DARK_SUBTRACT").ok().as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => spec.get_bool("dark_subtract", false),
    };
    if dark_subtract
        && calib_list(spec, "calib_dark").is_empty()
        && calib_list(spec, "calib_bias").is_empty()
    {
        return Err("已开启主暗场相减 (dark_subtract) 但未选择暗场/偏置帧; 请先选暗场帧 (深空同曝光同温), 或关闭该开关。".into());
    }
    // 主偏置相减 (默认开 = CFA 恒减现行语义; spec bias_subtract=0
    // 或 env SF_BIAS_SUBTRACT=0 关: 偏置只扣平场/坏点不减亮场,
    // P1 bias 恒减使 ds0 也掉帧的开关面)。恒读 spec 防连跑残留:
    // 壳恒写 0/1, env 仅主机 A/B。
    let bias_subtract = match std::env::var("SF_BIAS_SUBTRACT").ok().as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => spec.get_bool("bias_subtract", true),
    };
    // 校准路径: v70 用户拍板默认旧 RGB 路径 (legacy), CFA 拜耳域
    // 为实验 opt-in (SF_CALIB_CFA=1/spec calib_cfa=1; 全量验证
    // M31 掉帧/过校正与 M42 边缘亮点两异常归因中); 显式要求
    // CFA 却无校准帧时报错不静默。
    let calib_counts = (
        calib_list(spec, "calib_dark").len(),
        calib_list(spec, "calib_bias").len(),
        calib_list(spec, "calib_flat").len(),
    );
    let has_calib = calib_counts.0 + calib_counts.1 + calib_counts.2 > 0;
    let (calib_cfa, calib_cfa_forced) = calib_cfa_mode(spec)?;
    if calib_cfa_forced && !has_calib {
        return Err("已显式要求 CFA 校准 (SF_CALIB_CFA=1/calib_cfa=1) 但未选择暗场/偏置/平场帧; 请先选校准帧, 或去掉该要求。".into());
    }
    // 残留审计: requested 从 spec/env 原始请求写 (不由 effective
    // 反推), reason 区分显式关/缺键默认/env 强制。
    let (calib_requested, calib_reason) = calib_requested_reason(spec);
    set_calib_diag(
        result,
        if !has_calib { "none" } else if calib_cfa { "cfa" } else { "rgb-legacy" },
        calib_counts,
        None,
        Some((calib_requested, calib_reason)),
    );
    let mut prog2 = |d: i32, t: i32, s: &str| prog(d, t, s);
    // diag: 逐帧顺时针旋转角 (0=不旋转); 归一路径在 stack_mixed
    // 内覆盖为实际值, 其余路径全 0。
    result.set("frame_rotations",
        &vec!["0"; spec.frames.len()].join(","));
    // 横竖混组自动旋转: 纯 DNG/相机 RAW/JPG 组内有帧与多数帧
    // 方向不一致 (转置或 180° 倒置) 时改走归一路径, 画布取多数
    // 帧尺寸/方向, 只旋转少数帧; 无混组时走原路径逐字节不变。
    // 同宽高比不同分辨率仍按旧口径报错 (不借旋转路径静默缩放)。
    if pure_group_needs_rotation(spec) {
        return stack_mixed(spec, result, &mut opt, w_spec, h_spec,
            dark_subtract, bias_subtract, calib_cfa, &ckpt_note, &out_prefix, true, &mut prog2);
    }
    if all_dng {
        let paths: Vec<PathBuf> = spec.frames.iter().map(|(_, p)| PathBuf::from(p)).collect();
        let mut src = DngSource::new(paths, opt.hot_filter)?;
        // 探测失败的 DNG 帧必须有回退: 壳应把它们标为 argb 帧; 若仍标 dng 且不支持, 报错
        for (i, p) in src.probes.iter().enumerate() {
            if !p.supported {
                return Err(format!(
                    "第 {} 张 DNG 不受支持 ({})，且未提供预览回退帧。",
                    i + 1,
                    p.reason.clone().unwrap_or_default()
                ));
            }
        }
        let vignette = spec.get_bool("vignette", true);
        if !vignette {
            strip_gain_maps(&mut src);
        }
        let dark_paths = calib_list(spec, "calib_dark");
        let bias_paths = calib_list(spec, "calib_bias");
        let flat_paths = calib_list(spec, "calib_flat");
        if dark_paths.is_empty() && bias_paths.is_empty() && flat_paths.is_empty() {
            let (cache_note, reserved) = maybe_enable_cache(&mut src, &opt.temp_dir);
            opt.space_reserved_bytes = reserved;
            let cache_guard = src.cache_tag().map(|(dir, tag)| DngCacheCleanup {
                dir, tag, frames: src.paths.len(),
            });
            let rr = linear::stack(&mut src, &opt, &mut prog2);
            drop(cache_guard);
            let mut r = rr?;
            r.summary.insert_str(0, &format!("{}{}{}", ckpt_note, cache_note, src.probes[0].lens_note));
            let gaps = capture_gap_note(&src.paths, &opt.display_names);
            r.summary.push_str(&gaps);
            return finish_linear(result, r, &out_prefix);
        }
        let mut light = DngSource::new(src.paths.clone(), opt.hot_filter)?;
        if !vignette {
            strip_gain_maps(&mut light);
        }
        let (cache_note, reserved) = maybe_enable_cache(&mut light, &opt.temp_dir);
        opt.space_reserved_bytes = reserved;
        let cache_guard = light.cache_tag().map(|(dir, tag)| DngCacheCleanup {
            dir, tag, frames: light.paths.len(),
        });
        let (mut csrc, note): (Box<dyn LinearSource>, String) = if calib_cfa {
            let (cal, note, defects) = build_calib_cfa(
                &dark_paths, &bias_paths, &flat_paths, &src.probes, 0,
                vignette, dark_subtract, bias_subtract, &mut prog2)?;
            set_calib_diag(result, "cfa",
                (dark_paths.len(), bias_paths.len(), flat_paths.len()),
                Some(&CalibDiag::from(&cal.stats)), None);
            light.cfa = Some(cal);
            light.defects = defects;
            (Box::new(light), note)
        } else {
            let (w, h) = (linear::LinearSource::width(&src), linear::LinearSource::height(&src));
            let (cal, note, defects, diag) = build_calib(&dark_paths, &bias_paths, &flat_paths, w, h, src.probes[0].orientation, vignette, &opt.temp_dir, dark_subtract, bias_subtract, &mut prog2)?;
            set_calib_diag(result, "rgb-legacy",
                (dark_paths.len(), bias_paths.len(), flat_paths.len()),
                Some(&diag), None);
            light.defects = defects;
            (Box::new(calib::CalibSource::new(Box::new(light), std::sync::Arc::new(cal))), note)
        };
        let rr = linear::stack(csrc.as_mut(), &opt, &mut prog2);
        drop(csrc);
        drop(cache_guard);
        let mut r = rr?;
        r.summary.insert_str(0, &format!("{}{}{}{}", ckpt_note, note, cache_note, src.probes[0].lens_note));
        let gaps = capture_gap_note(&src.paths, &opt.display_names);
        r.summary.push_str(&gaps);
        finish_linear(result, r, &out_prefix)
    } else if all_raw {
        #[cfg(feature = "camraw")]
        {
            let paths: Vec<PathBuf> = spec.frames.iter().map(|(_, p)| PathBuf::from(p)).collect();
            let dark_paths = calib_list(spec, "calib_dark");
            let bias_paths = calib_list(spec, "calib_bias");
            let flat_paths = calib_list(spec, "calib_flat");
            if dark_paths.is_empty() && bias_paths.is_empty() && flat_paths.is_empty() {
                let mut src = crate::camraw::CameraRawSource::new(paths, opt.hot_filter)?;
                let (cache_note, reserved) = maybe_enable_cache_camraw(&mut src, &opt.temp_dir);
                opt.space_reserved_bytes = reserved;
                let cache_guard = src.cache_tag().map(|(dir, tag)| DngCacheCleanup {
                    dir, tag, frames: src.paths.len(),
                });
                let rr = linear::stack(&mut src, &opt, &mut prog2);
                drop(cache_guard);
                let mut r = rr?;
                r.summary.insert_str(0, &cache_note);
                finish_linear(result, r, &out_prefix)
            } else {
                let probe_src = crate::camraw::CameraRawSource::new(paths.clone(), opt.hot_filter)?;
                let (w, h) = (linear::LinearSource::width(&probe_src), linear::LinearSource::height(&probe_src));
                let light_orientation = probe_src.probes[0].orientation;
                let light_probes = probe_src.probes.clone();
                drop(probe_src);
                let vignette = spec.get_bool("vignette", true);
                let mut light = crate::camraw::CameraRawSource::new(paths, opt.hot_filter)?;
                let (cache_note, reserved) = maybe_enable_cache_camraw(&mut light, &opt.temp_dir);
                opt.space_reserved_bytes = reserved;
                let cache_guard = light.cache_tag().map(|(dir, tag)| DngCacheCleanup {
                    dir, tag, frames: light.paths.len(),
                });
                let (mut csrc, note): (Box<dyn LinearSource>, String) = if calib_cfa {
                    let (cal, note, defects) = build_calib_cfa(
                        &dark_paths, &bias_paths, &flat_paths, &light_probes, 0,
                        vignette, dark_subtract, bias_subtract, &mut prog2)?;
                    set_calib_diag(result, "cfa",
                        (dark_paths.len(), bias_paths.len(), flat_paths.len()),
                        Some(&CalibDiag::from(&cal.stats)), None);
                    light.cfa = Some(cal);
                    light.defects = defects;
                    (Box::new(light), note)
                } else {
                    let (cal, note, defects, diag) =
                        build_calib(&dark_paths, &bias_paths, &flat_paths, w, h, light_orientation, vignette, &opt.temp_dir, dark_subtract, bias_subtract, &mut prog2)?;
                    set_calib_diag(result, "rgb-legacy",
                        (dark_paths.len(), bias_paths.len(), flat_paths.len()),
                        Some(&diag), None);
                    light.defects = defects;
                    (Box::new(calib::CalibSource::new(Box::new(light), std::sync::Arc::new(cal))), note)
                };
                let rr = linear::stack(csrc.as_mut(), &opt, &mut prog2);
                drop(csrc);
                drop(cache_guard);
                let mut r = rr?;
                r.summary.insert_str(0, &format!("{}{}", note, cache_note));
                finish_linear(result, r, &out_prefix)
            }
        }
        #[cfg(not(feature = "camraw"))]
        {
            Err("此构建未启用相机 RAW 直读 (Android 默认启用; 主机 sfcli 需 --features camraw)。".into())
        }
    } else if all_argb && spec.frames.iter().all(|(k, _)| k == "argb") {
        let paths: Vec<PathBuf> = spec.frames.iter().map(|(_, p)| PathBuf::from(p)).collect();
        let mut src = ArgbLinSource::new(paths, w_spec, h_spec);
        let r = linear::stack(&mut src, &opt, &mut prog2)?;
        finish_linear(result, r, &out_prefix)
    } else if all_f16 {
        let paths: Vec<PathBuf> = spec.frames.iter().map(|(_, p)| PathBuf::from(p)).collect();
        let mut src = F16Source::new(paths, w_spec, h_spec);
        let r = linear::stack(&mut src, &opt, &mut prog2)?;
        finish_linear(result, r, &out_prefix)
    } else if all_fits {
        let paths: Vec<PathBuf> = spec.frames.iter().map(|(_, p)| PathBuf::from(p)).collect();
        let mut src = linear::FitsLinSource::new(paths)?;
        let note = format!("输入格式: {} ({} 张)\n", src.describe, src.paths.len());
        let r = linear::stack(&mut src, &opt, &mut prog2)?;
        let mut r = r;
        r.summary.insert_str(0, &note);
        finish_linear(result, r, &out_prefix)
    } else if all_tiff {
        let paths: Vec<PathBuf> = spec.frames.iter().map(|(_, p)| PathBuf::from(p)).collect();
        let mut src = linear::TiffLinSource::new_with_domain(paths, tiff_domain_spec(spec)?)?;
        let note = format!("输入格式: {} ({} 张)\n", src.describe, src.paths.len());
        let r = linear::stack(&mut src, &opt, &mut prog2)?;
        let mut r = r;
        r.summary.insert_str(0, &note);
        finish_linear(result, r, &out_prefix)
    } else {
        stack_mixed(spec, result, &mut opt, w_spec, h_spec, dark_subtract, bias_subtract, calib_cfa, &ckpt_note, &out_prefix, false, &mut prog2)
    }
}

/// 解析混合帧 kind: dng | raw | argb | argb@宽x高 | argb@宽x高@EXIF方向。
fn parse_frame_kind(kind: &str, path: &str) -> Result<FrameKind, String> {
    let mut parts = kind.split('@');
    match parts.next().unwrap_or("") {
        "dng" => Ok(FrameKind::Dng(PathBuf::from(path))),
        #[cfg(feature = "camraw")]
        "raw" => Ok(FrameKind::Raw(PathBuf::from(path))),
        #[cfg(not(feature = "camraw"))]
        "raw" => Err("此构建未启用相机 RAW 直读 (Android 默认启用; 主机 sfcli 需 --features camraw)。".into()),
        "argb" => {
            let dims = match parts.next() {
                Some(d) => {
                    let (w, h) = d.split_once('x')
                        .and_then(|(w, h)| Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?)))
                        .ok_or_else(|| format!("argb 帧尺寸声明无效: {}", kind))?;
                    if w <= 0 || h <= 0 {
                        return Err(format!("argb 帧尺寸声明无效: {}", kind));
                    }
                    Some((w, h))
                }
                None => None,
            };
            let ori = parts.next().and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            Ok(FrameKind::Argb(PathBuf::from(path), dims, ori))
        }
        other => Err(format!("未知帧种类: {}", other)),
    }
}

/// 纯组 (全 DNG / 全相机 RAW / 全 JPG·ARGB) 是否含与多数帧方向
/// 不一致的帧。探测失败/尺寸未知时返回 false, 交原路径报错,
/// 不在此掩盖不支持帧的明确错误。
fn pure_group_needs_rotation(spec: &Spec) -> bool {
    if spec.frames.len() < 2 {
        return false;
    }
    let base = |k: &str| k.split('@').next().unwrap_or(k).to_string();
    let kind0 = base(&spec.frames[0].0);
    if !matches!(kind0.as_str(), "dng" | "raw" | "argb")
        || spec.frames.iter().any(|(k, _)| base(k) != kind0)
    {
        return false;
    }
    let mut infos: Vec<((i32, i32), i32)> = Vec::with_capacity(spec.frames.len());
    for (kind, path) in &spec.frames {
        let info = match kind0.as_str() {
            "dng" => std::fs::read(path).ok().and_then(|data| {
                let p = dng::probe(&data);
                if p.supported {
                    Some(((p.display_width, p.display_height), p.orientation))
                } else {
                    None
                }
            }),
            "raw" => {
                #[cfg(feature = "camraw")]
                {
                    crate::camraw::probe(Path::new(path))
                        .and_then(|m| crate::camraw::meta_to_probe(&m))
                        .ok()
                        .map(|p| ((p.display_width, p.display_height), p.orientation))
                }
                #[cfg(not(feature = "camraw"))]
                {
                    None
                }
            }
            _ => match parse_frame_kind(kind, path) {
                Ok(FrameKind::Argb(_, Some(dims), ori)) => Some((dims, ori)),
                _ => None,
            },
        };
        match info {
            Some(v) if v.0.0 > 0 && v.0.1 > 0 => infos.push(v),
            _ => return false,
        }
    }
    let dims: Vec<(i32, i32)> = infos.iter().map(|v| v.0).collect();
    let Some(canvas) = majority_dims(&dims) else { return false };
    // 画布方向: 画布尺寸帧的多数 EXIF (并列取最早)。
    let mut canvas_ori = 0i32;
    let mut best = 0usize;
    for (i, &(d, ori)) in infos.iter().enumerate() {
        if d != canvas || linear::orientation_angle_deg(ori).is_none()
            || infos[..i].iter().any(|&(_, o)| o == ori)
        {
            continue;
        }
        let count = infos.iter().filter(|&&(dd, o)| dd == canvas && o == ori).count();
        if count > best {
            best = count;
            canvas_ori = ori;
        }
    }
    infos.iter().any(|&((nw, nh), ori)| {
        match rotation_correction_deg(ori, canvas_ori) {
            // 镜像性不一致也走归一路径, 由其明确报错。
            Err(_) => true,
            Ok(Some(deg)) => deg != 0,
            Ok(None) => {
                // 方向未知: 宽高比与画布互为转置才算横竖混组。
                let aspect = nw as f64 / nh as f64;
                let canvas_aspect = canvas.0 as f64 / canvas.1 as f64;
                (nw, nh) != canvas
                    && (1.0 / aspect - canvas_aspect).abs() / canvas_aspect <= 0.02
                    && (aspect - canvas_aspect).abs() / canvas_aspect > 0.02
            }
        }
    })
}

/// 混合帧组堆栈 (RAW/DNG/JPG 任意组合, 含纯组横竖混组经此归一)。
/// pure_rotate=true 为纯组自动旋转: 画布取多数帧 (忽略 spec
/// width/height 的首帧/最大帧口径), 曝光匹配/背景归一不默认
/// 开启 (与未混组同口径, 成片同档)。
#[allow(clippy::too_many_arguments)]
fn stack_mixed(
    spec: &Spec,
    result: &mut JobResult,
    opt: &mut LinOptions,
    w_spec: i32,
    h_spec: i32,
    dark_subtract: bool,
    bias_subtract: bool,
    calib_cfa: bool,
    ckpt_note: &str,
    out_prefix: &str,
    pure_rotate: bool,
    prog: &mut dyn FnMut(i32, i32, &str),
) -> Result<(), String> {
    let frames: Vec<FrameKind> = spec.frames.iter()
        .map(|(k, p)| parse_frame_kind(k, p))
        .collect::<Result<_, _>>()?;
    let (mut n_dng, mut n_raw, mut n_argb) = (0usize, 0usize, 0usize);
    for f in &frames {
        match f {
            FrameKind::Dng(_) => n_dng += 1,
            #[cfg(feature = "camraw")]
            FrameKind::Raw(_) => n_raw += 1,
            FrameKind::Argb(_, _, _) => n_argb += 1,
        }
    }
    let mut src = MixedSource::new(frames, opt.hot_filter)?;
    if !spec.get_bool("vignette", true) {
        if let Some(d) = src.dng_mut() {
            strip_gain_maps(d);
        }
    }
    if pure_rotate {
        // 画布已是多数帧尺寸/方向 (MixedSource 缺省), 不被 spec
        // 的首帧/最大帧尺寸覆盖成少数帧方向。
        if src.w <= 0 || src.h <= 0 {
            return Err("横竖混组画布尺寸未确定 (帧尺寸未知)".into());
        }
    } else if w_spec != 0 || h_spec != 0 {
        src.set_canvas(w_spec, h_spec)?;
    } else if src.w <= 0 || src.h <= 0 {
        return Err("混合帧组首帧为未声明尺寸的预览图，且任务未提供有效画布尺寸".into());
    }
    // 混合组默认开启曝光匹配 + 背景归一 (不同格式/曝光的亮度口径
    // 必须对齐; spec 显式 exposure_match=0 / norm_bg=0 可关)。
    // 纯组自动旋转与未混组同口径 (lin_options 缺省: 曝光匹配关、
    // 背景归一开), 不因走归一路径改变成片口径。
    opt.exposure_match = spec.get_bool("exposure_match", !pure_rotate);
    opt.normalize_bg = spec.get_bool("norm_bg", true);
    let rotations = src.frame_rotations();
    result.kv.retain(|(k, _)| k != "frame_rotations");
    result.set("frame_rotations",
        &rotations.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(","));
    let mut note = if pure_rotate {
        format!(
            "横竖混组自动旋转: DNG {} 张 / 相机RAW {} 张 / JPG·PNG {} 张, 画布 {}×{} (多数帧方向, 统一线性管线)\n",
            n_dng, n_raw, n_argb, src.w, src.h
        )
    } else {
        format!(
            "混合帧组: DNG {} 张 / 相机RAW {} 张 / JPG·PNG {} 张, 画布 {}×{} (统一线性管线)\n",
            n_dng, n_raw, n_argb, src.w, src.h
        )
    };
    note.push_str(&format!(
        "逐帧旋转角 (顺时针, 0=不旋转): {}\n",
        rotations.iter().enumerate()
            .map(|(i, d)| format!("第{}帧 {}°", i + 1, d))
            .collect::<Vec<_>>().join("; ")
    ));
    // 混合尺寸结构化 diag (旧仅 summary 文案, 对账靠猜): 输入帧数/
    // 尺寸组数/未知尺寸数/归一帧数/画布, 恒写不靠缺键。
    {
        let mut groups: Vec<(i32, i32)> = Vec::new();
        let mut unknown = 0usize;
        for i in 0..spec.frames.len() as i32 {
            match src.native_dims(i) {
                Some(d) if d.0 > 0 && d.1 > 0 => {
                    if !groups.contains(&d) { groups.push(d); }
                }
                _ => unknown += 1,
            }
        }
        result.set_i64("input_frame_count", spec.frames.len() as i64);
        result.set_i64("input_size_groups", groups.len() as i64);
        result.set_i64("input_size_unknown", unknown as i64);
        result.set_i64("canvas_width", src.w as i64);
        result.set_i64("canvas_height", src.h as i64);
        result.set("stack_path", if pure_rotate { "pure_rotate" } else { "mixed" });
    }
    let normalized = src.normalized_frames();
    result.set_i64("normalized_frame_count", normalized.len() as i64);
    if normalized.is_empty() {
        note.push_str("尺寸/方向归一: 全部帧与画布同尺寸直通\n");
    } else {
        note.push_str(&format!(
            "尺寸/方向归一 (旋转后同尺寸逐像素精确, 余者线性域双线性): {}\n",
            normalized.join("; ")));
    }
    if n_argb > 0 && (n_dng + n_raw) > 0 {
        note.push_str("色域注明: JPG/PNG 为已成像 sRGB (白平衡/色调曲线已烘焙、色域裁到 sRGB、8位量化), 线性化后与 RAW 线性数据同管线; RAW 高光与广色域在 JPG 帧中不可恢复, 曝光匹配与背景归一已默认开启对齐亮度口径\n");
    }
    // 解码缓存: DNG/RAW 子源各一份 (tag 后缀区分, 防同名覆盖)
    let mut guards: Vec<DngCacheCleanup> = Vec::new();
    let mut reserved = 0i64;
    if let Some(d) = src.dng_mut() {
        let (cache_note, r) = maybe_enable_cache_tagged(d, &opt.temp_dir, "d");
        note.push_str(&cache_note);
        reserved = reserved.max(r);
        if let Some((dir, tag)) = d.cache_tag() {
            guards.push(DngCacheCleanup { dir, tag, frames: d.paths.len() });
        }
    }
    #[cfg(feature = "camraw")]
    if let Some(r) = src.raw_mut() {
        let (cache_note, rr) = maybe_enable_cache_camraw_tagged(r, &opt.temp_dir, "r");
        note.push_str(&cache_note);
        reserved = reserved.max(rr);
        if let Some((dir, tag)) = r.cache_tag() {
            guards.push(DngCacheCleanup { dir, tag, frames: r.paths.len() });
        }
    }
    opt.space_reserved_bytes = reserved;
    let dark_paths = calib_list(spec, "calib_dark");
    let bias_paths = calib_list(spec, "calib_bias");
    let flat_paths = calib_list(spec, "calib_flat");
    let vignette = spec.get_bool("vignette", true);
    let mut prog2 = |d: i32, t: i32, s: &str| prog(d, t, s);
    let rr = if dark_paths.is_empty() && bias_paths.is_empty() && flat_paths.is_empty() {
        linear::stack(&mut src, opt, &mut prog2)
    } else {
        if calib_cfa {
            // CFA 主帧在传感器坐标, 与画布方向/旋转无关; RAW 亮场
            // 传感器须一致, JPG 帧跳过并明示。
            let mut light_probes: Vec<dng::Probe> = Vec::new();
            if let Some(d) = src.dng_mut() {
                light_probes.extend(d.probes.iter().cloned());
            }
            #[cfg(feature = "camraw")]
            if let Some(r) = src.raw_mut() {
                light_probes.extend(r.probes.iter().cloned());
            }
            let (cal, cal_note, defects) = build_calib_cfa(
                &dark_paths, &bias_paths, &flat_paths, &light_probes, n_argb,
                vignette, dark_subtract, bias_subtract, &mut prog2)?;
            set_calib_diag(result, "cfa",
                (dark_paths.len(), bias_paths.len(), flat_paths.len()),
                Some(&CalibDiag::from(&cal.stats)), None);
            note.push_str(&cal_note);
            src.set_cfa(Some(cal), defects);
            linear::stack(&mut src, opt, &mut prog2)
        } else {
            // 校准主帧须变换到画布 (多数帧) 方向, 不是首帧方向:
            // 首帧横幅时按首帧方向建主帧会与竖画布逐像素错位。
            let light_orientation = if src.canvas_orientation() != 0 {
                src.canvas_orientation()
            } else {
                (0..src.count())
                    .map(|i| src.frame_orientation(i))
                    .find(|&o| o != 0)
                    .unwrap_or(1)
            };
            let (cal, cal_note, defects, diag) = build_calib(
                &dark_paths, &bias_paths, &flat_paths, src.w, src.h,
                light_orientation, vignette, &opt.temp_dir, dark_subtract, bias_subtract, &mut prog2)?;
            set_calib_diag(result, "rgb-legacy",
                (dark_paths.len(), bias_paths.len(), flat_paths.len()),
                Some(&diag), None);
            note.push_str(&cal_note);
            if n_argb > 0 {
                note.push_str("校准注明: 平场/主暗场按画布逐像素作用于全部帧, JPG 帧为已成像数据, 该校正对其为近似\n");
            }
            src.set_defects(defects);
            let mut csrc = calib::CalibSource::new(Box::new(src), std::sync::Arc::new(cal));
            let r = linear::stack(&mut csrc, opt, &mut prog2);
            drop(csrc);
            r
        }
    };
    drop(guards);
    let mut r = rr?;
    r.summary.insert_str(0, &format!("{}{}", ckpt_note, note));
    finish_linear(result, r, out_prefix)
}

#[cfg(test)]
mod checkpoint_identity_tests {
    use super::{check_identity, publish_no_replace, validate_checkpoint_identity, IdentityError, Spec};
    use std::path::Path;
    use std::collections::HashMap;

    #[test]
    fn pure_group_rotation_detection() {
        use super::pure_group_needs_rotation;
        let mk = |frames: Vec<(&str, &str)>| Spec {
            kv: HashMap::new(),
            frames: frames.into_iter()
                .map(|(k, p)| (k.to_string(), p.to_string())).collect(),
            group_frames: Vec::new(),
        };
        // 纯 JPG 首帧横幅、其余竖幅 (EXIF 6) -> 需旋转。
        assert!(pure_group_needs_rotation(&mk(vec![
            ("argb@4096x3072@1", "a"), ("argb@3072x4096@6", "b"),
            ("argb@3072x4096@6", "c")])));
        // 同尺寸 180° 倒置 -> 需旋转。
        assert!(pure_group_needs_rotation(&mk(vec![
            ("argb@4096x3072@1", "a"), ("argb@4096x3072@3", "b"),
            ("argb@4096x3072@1", "c")])));
        // 全同方向 -> 不走归一 (原路径逐字节不变)。
        assert!(!pure_group_needs_rotation(&mk(vec![
            ("argb@3072x4096@6", "a"), ("argb@3072x4096@6", "b")])));
        // 同宽高比不同分辨率 -> 不借旋转路径缩放, 旧口径处理。
        assert!(!pure_group_needs_rotation(&mk(vec![
            ("argb@4096x3072@1", "a"), ("argb@2048x1536@1", "b")])));
        // 混合种类不算纯组 (走既有混合路径)。
        assert!(!pure_group_needs_rotation(&mk(vec![
            ("argb@4096x3072@1", "a"), ("dng", "b")])));
        // 未声明尺寸的 argb 无方向信息 -> 不判定。
        assert!(!pure_group_needs_rotation(&mk(vec![
            ("argb", "a"), ("argb", "b")])));
    }

    fn spec(dir: &std::path::Path, source: &str) -> Spec {
        let mut kv = HashMap::new();
        kv.insert("checkpoint_task_id".into(), "42".into());
        kv.insert("checkpoint_source_fingerprint".into(), source.into());
        kv.insert("checkpoint_request_fingerprint".into(), "b".repeat(64));
        kv.insert("checkpoint_dir".into(), dir.to_string_lossy().into_owned());
        Spec { kv, frames: Vec::new(), group_frames: Vec::new() }
    }

    #[test]
    fn identity_is_created_then_reused_only_for_same_inputs() {
        let dir = std::env::temp_dir().join(format!("sf-checkpoint-id-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let first = spec(&dir, &"a".repeat(64));
        assert!(validate_checkpoint_identity(&first).unwrap().is_some());
        assert!(validate_checkpoint_identity(&first).unwrap().is_some());
        let changed = spec(&dir, &"c".repeat(64));
        assert!(validate_checkpoint_identity(&changed).unwrap_err().contains("旧检查点"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_checkpoint_from_another_task_is_reset_not_fatal() {
        use super::check_identity_or_reset;
        let root = std::env::temp_dir().join(format!("sf-stale-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let dir = root.join("starstack_checkpoints").join("task_1").join("native");
        // 旧任务 (66 帧那次) 留下的目录: 身份 + 一个子目录里的检查点碎片
        let old = spec(&dir, &"a".repeat(64));
        assert!(validate_checkpoint_identity(&old).unwrap().is_some());
        std::fs::create_dir_all(dir.join("gen")).unwrap();
        std::fs::write(dir.join("gen").join("junk.bin"), b"x").unwrap();
        // 新任务: 源指纹不同 -> 旧的 check_identity 会拒绝, 现在应清理后成功
        let new = spec(&dir, &"c".repeat(64));
        assert!(validate_checkpoint_identity(&new).is_err());
        let (id, note) = check_identity_or_reset(&new).map_err(|e| e.into_message()).unwrap();
        assert!(id.is_some());
        assert!(note.contains("已清理"), "note={}", note);
        assert!(!dir.join("gen").exists(), "旧碎片应被清掉");
        assert!(validate_checkpoint_identity(&new).unwrap().is_some(), "新身份应已写入");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_reset_refuses_directories_outside_the_checkpoint_root() {
        use super::check_identity_or_reset;
        let dir = std::env::temp_dir().join(format!("sf-notroot-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let old = spec(&dir, &"a".repeat(64));
        assert!(validate_checkpoint_identity(&old).unwrap().is_some());
        std::fs::write(dir.join("keep.txt"), b"x").unwrap();
        let new = spec(&dir, &"c".repeat(64));
        // 不在 starstack_checkpoints 下: 不删, 降级为 Io (本次不续算, 任务照跑)
        match check_identity_or_reset(&new) {
            Err(IdentityError::Io(m)) => assert!(m.contains("未清理"), "m={}", m),
            other => panic!("应降级为 Io, 实际 {:?}", other.map(|_| ())),
        }
        assert!(dir.join("keep.txt").exists(), "目录外约定之外的内容不得被删");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gap_note_flags_a_missing_stretch_of_photos() {
        use super::gap_note_from_times;
        let names: Vec<String> = (0..6).map(|i| format!("第{}张", i)).collect();
        let t = |v: &[f64]| v.iter().map(|x| Some(*x)).collect::<Vec<_>>();
        let even = gap_note_from_times(&t(&[0.0, 12.0, 24.0, 36.0, 48.0, 60.0]), &names);
        assert!(even.contains("+12.0") && !even.contains("[提示]"), "{}", even);
        let gap = gap_note_from_times(&t(&[0.0, 12.0, 24.0, 36.0, 48.0, 180.0]), &names);
        assert!(gap.contains("第5张") && gap.contains("可能缺了照片"), "{}", gap);
        assert!(gap_note_from_times(&[None, None], &names).is_empty());
    }

    #[test]
    fn publish_falls_back_to_rename_when_hard_links_are_denied() {
        let dir = std::env::temp_dir().join(format!("sf-publish-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let denied = |_: &Path, _: &Path| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        let (temp, dest) = (dir.join("a.part"), dir.join("a"));
        std::fs::write(&temp, "payload").unwrap();
        publish_no_replace(&temp, &dest, &denied).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "payload");
        assert!(!temp.exists());
        // 目标已存在时, 回退路径不得覆盖
        std::fs::write(&temp, "other").unwrap();
        let e = publish_no_replace(&temp, &dest, &denied).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "payload");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn io_failure_is_classified_as_unavailable_not_invalid() {
        // 把检查点目录指到一个“普通文件”之下, create_dir_all 必然失败 (环境类错误)
        let base = std::env::temp_dir().join(format!("sf-ckpt-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let blocker = base.join("file");
        std::fs::write(&blocker, "x").unwrap();
        let input = spec(&blocker.join("sub"), &"a".repeat(64));
        assert!(matches!(check_identity(&input), Err(IdentityError::Io(_))));
        // 身份不一致 = 旧检查点属于别的任务 (Stale, 由上层清理后重来), 不再是致命错误
        let dir = base.join("ok");
        let first = spec(&dir, &"a".repeat(64));
        assert!(check_identity(&first).is_ok());
        let changed = spec(&dir, &"c".repeat(64));
        assert!(matches!(check_identity(&changed), Err(IdentityError::Stale(_))));
        // 参数本身非法才是 Invalid
        let mut bad = spec(&dir, &"a".repeat(64));
        bad.kv.insert("checkpoint_task_id".into(), "-3".into());
        assert!(matches!(check_identity(&bad), Err(IdentityError::Invalid(_))));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn identity_symlink_is_rejected() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("sf-checkpoint-link-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let outside = dir.with_extension("outside");
        std::fs::write(&outside, "not an identity").unwrap();
        symlink(&outside, dir.join("identity.v1")).unwrap();
        let input = spec(&dir, &"a".repeat(64));
        assert!(validate_checkpoint_identity(&input).unwrap_err().contains("普通文件"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(outside);
    }
}

/// DNG 缓存作用域守卫。放在 job 层而非 DngSource 上，避免并行 fork
/// 的多个帧源共享同一缓存时，任一 worker Drop 就提前删除其他 worker 的文件。
struct DngCacheCleanup {
    dir: PathBuf,
    tag: String,
    frames: usize,
}

impl Drop for DngCacheCleanup {
    fn drop(&mut self) {
        linear::clear_dng_cache(&self.dir, &self.tag, self.frames);
    }
}

/// 解码缓存: 空间充足时启用 (每帧 W×H×2 字节), 返回摘要行。
/// DNG 与相机 RAW 共用空间判定; 相机 RAW 无分带熵解码, 无缓存
/// 时累积每带每帧整帧重解 LibRaw, 缓存收益远大于 DNG。
/// 启用解码缓存所需的可用空间: 缓存本体 + BandStore 峰值估算
/// (64 B/px; 实测峰值 59 B/px, 见 cache-threshold PEAK-REPORT)
/// + 固定预留。预留覆盖产物文件 (argb+weakmask+f16 约 11 B/px,
/// 且在缓存清理后才写)、掩版/规格等小文件与文件系统余量;
/// 实测 10 张 NEF 峰值 = 缓存 467 + BandStore 1378 MiB, 预留
/// 本身未被占用, 256 MiB 足够。注意: 检查点 generation
/// (旧+新约 100 B/px) 不在本公式内, 由 linear 层单独判定
/// (空间不够时优先保缓存、自动关检查点)。
pub(crate) fn cache_need_bytes(width: i32, height: i32, frames: usize) -> i64 {
    let px = width as i64 * height as i64;
    px * 2 * frames as i64 + px * 64 + (256 << 20)
}

fn cache_decision(width: i32, height: i32, frames: usize, dir: &std::path::Path) -> (Option<String>, String) {
    if std::env::var("SF_NO_DECODE_CACHE").is_ok() || frames == 0 {
        return (None, String::new());
    }
    let need = width as i64 * height as i64 * 2 * frames as i64;
    let total = cache_need_bytes(width, height, frames);
    let free = linear::statvfs_free(dir);
    if free <= 0 || free < total {
        return (None, format!(
            "解码缓存: 未启用 (可用空间 {} MB 不足, 需约 {} MB)\n",
            free.max(0) >> 20,
            total >> 20
        ));
    }
    let tag = format!(
        "{:x}{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        std::process::id()
    );
    (Some(tag), format!("解码缓存: 已启用 (每帧只做一次熵解码, 约 {} MB 临时文件, 结束后自动清理)\n", need >> 20))
}

/// 返回 (摘要行, 缓存门槛字节)。门槛量无论缓存是否启用都报给
/// linear 层做检查点空间判定 (优先保缓存的口径)。
fn maybe_enable_cache(src: &mut DngSource, dir: &std::path::Path) -> (String, i64) {
    maybe_enable_cache_tagged(src, dir, "")
}
fn maybe_enable_cache_tagged(src: &mut DngSource, dir: &std::path::Path, suffix: &str) -> (String, i64) {
    if src.probes.is_empty() {
        return (String::new(), 0);
    }
    let (w, h, n) = (src.probes[0].width, src.probes[0].height, src.paths.len());
    let (tag, note) = cache_decision(w, h, n, dir);
    if let Some(tag) = tag {
        src.enable_cache(dir, &format!("{}{}", tag, suffix));
    }
    (note, cache_need_bytes(w, h, n))
}

#[cfg(feature = "camraw")]
fn maybe_enable_cache_camraw(src: &mut crate::camraw::CameraRawSource, dir: &std::path::Path) -> (String, i64) {
    maybe_enable_cache_camraw_tagged(src, dir, "")
}
#[cfg(feature = "camraw")]
fn maybe_enable_cache_camraw_tagged(src: &mut crate::camraw::CameraRawSource, dir: &std::path::Path, suffix: &str) -> (String, i64) {
    if src.probes.is_empty() {
        return (String::new(), 0);
    }
    let (w, h, n) = (src.probes[0].width, src.probes[0].height, src.paths.len());
    let (tag, note) = cache_decision(w, h, n, dir);
    if let Some(tag) = tag {
        src.enable_cache(dir, &format!("{}{}", tag, suffix));
    }
    (note, cache_need_bytes(w, h, n))
}

#[cfg(test)]
mod cache_need_tests {
    use super::cache_need_bytes;

    #[test]
    fn cache_need_matches_measured_thresholds() {
        // NEF 6064x4040: 缓存 46.7 MiB/帧 + BandStore 估算 1495 MiB + 预留 256 MiB
        assert_eq!(cache_need_bytes(6064, 4040, 10) >> 20, 2218);
        assert_eq!(cache_need_bytes(6064, 4040, 90) >> 20, 5956);
        // 手机 DNG 4096x3072 x90
        assert_eq!(cache_need_bytes(4096, 3072, 90) >> 20, 3184);
    }
}

fn calib_list(spec: &Spec, key: &str) -> Vec<PathBuf> {
    spec.get(key)
        .map(|v| v.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// 读取校正帧: 暗场(或偏置) → 坏点表; 平场(可再扣偏置) → 除。
fn strip_gain_maps(src: &mut DngSource) {
    for p in src.probes.iter_mut() {
        p.gain_maps = Default::default();
        p.lens_note = p.lens_note.replace("已用于暗角校正", "暗角校正已关闭");
    }
}

/// 校准帧分类: true = DNG 原生可读, false = 相机 RAW 直读。
fn calib_is_dng(path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(data) => dng::probe(&data).supported,
        Err(_) => false,
    }
}

/// 校准帧源: 与亮场同口径启用落盘解码缓存。master_robust_mean
/// 按带逐帧调 begin_band_frame, 无缓存时相机 RAW 每带整帧重解
/// LibRaw (4040 行高、128 行带 ≈ 32 次/帧), DNG 也每带重做熵
/// 解码; 缓存后每帧只解一次。返回清理守卫, 调用方在主帧算完
/// 后 drop (临时文件自动删除); 空间不足时回退无缓存并在摘要注明。
fn calib_source(
    paths: &[PathBuf],
    vignette: bool,
    temp_dir: &Path,
    canvas: (i32, i32),
) -> Result<(Box<dyn linear::LinearSource>, Vec<DngCacheCleanup>, String), String> {
    if paths.is_empty() {
        return Err("校准帧为空".into());
    }
    let dng_flags: Vec<bool> = paths.iter().map(|p| calib_is_dng(p)).collect();
    // 校准帧横竖混组: 组内方向不一致 (转置/180°) 或与画布尺寸
    // 不一致时走 MixedSource 逐帧旋转归一到首帧方向画布, 主帧
    // 再由 master() 整体变换到亮场画布方向; 全一致时走原严格
    // 帧源逐字节不变。DNG+相机 RAW 混合 (第二梯队 6) 同此路径。
    let infos: Vec<Option<((i32, i32), i32)>> = paths.iter().zip(&dng_flags)
        .map(|(path, &is_dng)| {
            if is_dng {
                std::fs::read(path).ok().map(|data| {
                    let pr = dng::probe(&data);
                    ((pr.display_width, pr.display_height), pr.orientation)
                })
            } else {
                #[cfg(feature = "camraw")]
                {
                    crate::camraw::probe(path)
                        .and_then(|m| crate::camraw::meta_to_probe(&m))
                        .ok()
                        .map(|pr| ((pr.display_width, pr.display_height), pr.orientation))
                }
                #[cfg(not(feature = "camraw"))]
                {
                    None
                }
            }
        }).collect();
    let first_ori = infos.first().copied().flatten().map(|v| v.1)
        .unwrap_or_else(|| calib_orientation(&paths[0]));
    let mixed_kinds = dng_flags.iter().any(|&f| f) && dng_flags.iter().any(|&f| !f);
    let needs_mixed = mixed_kinds || infos.iter().any(|info| match info {
        Some((dims, ori)) => *dims != canvas
            || rotation_correction_deg(*ori, first_ori) != Ok(Some(0)),
        None => false,
    });
    if needs_mixed {
        #[cfg(not(feature = "camraw"))]
        if dng_flags.iter().any(|&f| !f) {
            return Err("校准帧为相机 RAW, 但此构建未启用直读 (主机 sfcli 需 --features camraw)".into());
        }
        let frames: Vec<FrameKind> = paths.iter().zip(&dng_flags).map(|(path, &is_dng)| {
            if is_dng {
                FrameKind::Dng(path.clone())
            } else {
                #[cfg(feature = "camraw")]
                {
                    FrameKind::Raw(path.clone())
                }
                #[cfg(not(feature = "camraw"))]
                {
                    FrameKind::Dng(path.clone())
                }
            }
        }).collect();
        let mut s = MixedSource::new(frames, false)?;
        if !vignette {
            if let Some(d) = s.dng_mut() { strip_gain_maps(d); }
        }
        // 参考方向 = 首帧方向 (master() 按首帧方向 reorient),
        // 不能用多数方向, 否则 180° 多数帧会让主帧整体倒置。
        s.set_canvas_with_orientation(canvas.0, canvas.1, first_ori)?;
        let mut guards = Vec::new();
        let mut note = format!(
            "校准帧方向归一: 逐帧旋转角 (顺时针) {}\n",
            s.frame_rotations().iter().enumerate()
                .map(|(i, d)| format!("第{}帧 {}°", i + 1, d))
                .collect::<Vec<_>>().join("; ")
        );
        if let Some(d) = s.dng_mut() {
            let (n, _) = maybe_enable_cache_tagged(d, temp_dir, "cd");
            note.push_str(&n);
            if let Some((dir, tag)) = d.cache_tag() {
                guards.push(DngCacheCleanup { dir, tag, frames: d.paths.len() });
            }
        }
        #[cfg(feature = "camraw")]
        if let Some(r) = s.raw_mut() {
            let (n, _) = maybe_enable_cache_camraw_tagged(r, temp_dir, "cr");
            note.push_str(&n);
            if let Some((dir, tag)) = r.cache_tag() {
                guards.push(DngCacheCleanup { dir, tag, frames: r.paths.len() });
            }
        }
        return Ok((Box::new(s), guards, note));
    }
    if dng_flags.iter().all(|&f| f) {
        let mut s = DngSource::new(paths.to_vec(), false)?;
        if !vignette {
            strip_gain_maps(&mut s);
        }
        let (note, _) = maybe_enable_cache(&mut s, temp_dir);
        let guards = s.cache_tag().map(|(dir, tag)| vec![DngCacheCleanup {
            dir, tag, frames: s.paths.len(),
        }]).unwrap_or_default();
        return Ok((Box::new(s), guards, note));
    }
    #[cfg(feature = "camraw")]
    {
        let mut s = crate::camraw::CameraRawSource::new(paths.to_vec(), false)?;
        let (note, _) = maybe_enable_cache_camraw(&mut s, temp_dir);
        let guards = s.cache_tag().map(|(dir, tag)| vec![DngCacheCleanup {
            dir, tag, frames: s.paths.len(),
        }]).unwrap_or_default();
        Ok((Box::new(s), guards, note))
    }
    #[cfg(not(feature = "camraw"))]
    {
        let _ = temp_dir;
        Err("校准帧为相机 RAW, 但此构建未启用直读 (主机 sfcli 需 --features camraw)".into())
    }
}

/// 校准帧首帧 EXIF 方向 (DNG probe / 相机 RAW flip 映射), 读不到按 1。
fn calib_orientation(path: &Path) -> i32 {
    if calib_is_dng(path) {
        if let Ok(data) = std::fs::read(path) {
            return dng::probe(&data).orientation;
        }
        return 1;
    }
    #[cfg(feature = "camraw")]
    {
        if let Ok(meta) = crate::camraw::probe(path) {
            if let Ok(p) = crate::camraw::meta_to_probe(&meta) {
                return p.orientation;
            }
        }
    }
    1
}

fn find_calib_defects(
    paths: &[PathBuf],
    w: i32,
    h: i32,
) -> Result<calib::Defects, String> {
    let dng_flags: Vec<bool> = paths.iter().map(|p| calib_is_dng(p)).collect();
    if dng_flags.iter().all(|&f| f) {
        return calib::find_defects(paths, w, h);
    }
    #[cfg(feature = "camraw")]
    {
        calib::find_defects_with(paths.len(), w, h, |i| {
            if dng_flags[i] {
                let data = std::fs::read(&paths[i])
                    .map_err(|e| format!("读取第 {} 张失败: {}", i + 1, e))?;
                let p = dng::probe(&data);
                if !p.supported {
                    return Err(format!("第 {} 张不是受支持的 RAW DNG", i + 1));
                }
                let bayer = dng::decode_bayer(&data, &p).map_err(|e| e.0)?;
                return Ok((p, bayer));
            }
            let (meta, kind, bayer) = crate::camraw::decode(&paths[i])?;
            if kind != 0 {
                return Err(format!(
                    "第 {} 张校准帧数据为 {} 通道而非 Bayer 单通道, 不支持",
                    i + 1,
                    crate::camraw::kind_name(kind)
                ));
            }
            let p = crate::camraw::meta_to_probe(&meta)?;
            Ok((p, bayer))
        })
    }
    #[cfg(not(feature = "camraw"))]
    {
        Err("校准帧为相机 RAW, 但此构建未启用直读 (主机 sfcli 需 --features camraw)".into())
    }
}

/// 校准阶段峰值内存估算 (字节)。口径 (每像素):
/// - 坏点检测 find_defects: sum u32 4 + max u16 2 + mean f32 4
///   + 当前帧 Bayer u16 2 = 12 B/px;
/// - 主帧 master_robust_mean: 输出三平面 f32 = 12 B/px, 条带
///   samples 封顶约 32 MiB, 另加 r/g/b 带缓冲, 合计按 64 MiB 计;
/// - 偏置+平场同时存在时两份主帧并存 = 24 B/px (50MP 约 1.2 GB,
///   此前无预检, 可能被系统低内存杀掉且无任何提示)。
/// 各阶段顺序执行不叠加, 峰值取各阶段最大值。
fn calib_peak_estimate(w: i32, h: i32, defects: bool, bias_master: bool, flat: bool, dark_master: bool) -> u64 {
    let px = (w.max(0) as u64).saturating_mul(h.max(0) as u64);
    let mut peak = 0u64;
    if defects {
        peak = peak.max(px.saturating_mul(12));
    }
    if bias_master || flat || dark_master {
        // 并存主帧份数: 偏置(平场扣偏置时)+平场+暗场(全量相减时,
        // f32 主帧转 f16 后释放, 转存瞬间 12+6=18 B/px 按一份计)
        let masters = 12 * (bias_master as u64 + flat as u64 + dark_master as u64);
        peak = peak.max(px.saturating_mul(masters).saturating_add(64 * 1024 * 1024));
    }
    peak
}

/// 校准内存预算: 环境变量 SF_CALIB_MEM_BUDGET_MB 可覆盖 (测试/主机);
/// 否则按 /proc/meminfo MemAvailable 的一半、封顶 2 GiB、下限
/// 1 GiB (下限太低会误拦正常校准: Siril 6248×4176 全开峰值
/// 估算 661 MiB, 主机 MemAvailable 低时曾被 512 MiB 下限误拦)。
/// 读不到时用 1 GiB 保守值。
fn calib_mem_budget() -> u64 {
    if let Ok(v) = std::env::var("SF_CALIB_MEM_BUDGET_MB") {
        if let Ok(mb) = v.trim().parse::<u64>() {
            return mb.saturating_mul(1024 * 1024);
        }
    }
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                if let Some(kb) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                    return (kb * 1024 / 2).clamp(1024 * 1024 * 1024, 2 * 1024 * 1024 * 1024);
                }
            }
        }
    }
    1024 * 1024 * 1024
}


/// 校准路径选择 (审计 Phase3-1): v70 默认旧 RGB 路径 (去马赛克后
/// f16 暗场 + 16px 粗平场); SF_CALIB_CFA=1 或 spec calib_cfa=1
/// 显式开 CFA 拜耳域逐像素 (实验 opt-in, 无校准帧时报错,
/// 不静默当无校准)。env 优先于 spec; 非法值明确报错。
/// 返回 (是否 CFA, 是否显式要求)。
fn calib_cfa_mode(spec: &Spec) -> Result<(bool, bool), String> {
    if let Ok(v) = std::env::var("SF_CALIB_CFA") {
        return match v.trim() {
            "1" => Ok((true, true)),
            "0" => Ok((false, false)),
            other => Err(format!(
                "SF_CALIB_CFA 取值非法: {:?} (应为 1=CFA 拜耳域校准, 0=旧 RGB 校准)",
                other
            )),
        };
    }
    match spec.get("calib_cfa") {
        None => Ok((false, false)),
        Some("1") => Ok((true, true)),
        Some("0") => Ok((false, false)),
        Some(other) => Err(format!(
            "spec calib_cfa 取值非法: {:?} (应为 1 或 0)",
            other
        )),
    }
}

/// diag 校准统计 (CFA/legacy 统一口径, P6): legacy 此前无坏点/
/// 平场 diag 键, 只能解析摘要; 现两路同键。flat_cc/clamped 无
/// 平场时 None, diag 写 na 不写 0.0000 冒充数值。
#[derive(Default)]
struct CalibDiag {
    dark_subtracted: bool,
    bias_subtracted: bool,
    hot: usize,
    cold: usize,
    flat_defects: usize,
    rejected: bool,
    flat_corner_center: Option<f64>,
    flat_clamped: Option<i64>,
    flat_smoothed: bool,
    flat_applied: bool,
    warnings: Vec<String>,
}

impl From<&calib::CfaStats> for CalibDiag {
    fn from(st: &calib::CfaStats) -> Self {
        CalibDiag {
            dark_subtracted: st.dark_subtracted,
            bias_subtracted: st.bias_subtracted,
            hot: st.hot_defects,
            cold: st.cold_defects,
            flat_defects: st.flat_defects,
            rejected: st.defects_rejected,
            flat_corner_center: if st.has_flat {
                Some(st.flat_corner_center)
            } else {
                None
            },
            flat_clamped: if st.has_flat {
                Some(st.flat_clamped as i64)
            } else {
                None
            },
            flat_smoothed: st.flat_smoothed,
            flat_applied: st.has_flat,
            warnings: st.warnings.clone(),
        }
    }
}

/// diag 校准键 (恒写 calib_path/requested/effective; 有校准帧时
/// 带帧数与坏点/平场统计, 两路同键): 界面/对账据此区分实际
/// 生效路径, 不静默。
/// spec/env 原始校准请求 + 原因码 (残留审计第3项):
/// requested=cfa/legacy; reason=spec_on/spec_off(显式关)/
/// spec_missing_default_legacy(缺键)/env_forced/env_off。
fn calib_requested_reason(spec: &Spec) -> (&'static str, &'static str) {
    if let Ok(v) = std::env::var("SF_CALIB_CFA") {
        return match v.trim() {
            "1" => ("cfa", "env_forced"),
            _ => ("legacy", "env_off"),
        };
    }
    match spec.get("calib_cfa") {
        Some("1") => ("cfa", "spec_on"),
        Some("0") => ("legacy", "spec_off"),
        _ => ("legacy", "spec_missing_default_legacy"),
    }
}

fn set_calib_diag(
    result: &mut JobResult,
    path: &str,
    counts: (usize, usize, usize),
    stats: Option<&CalibDiag>,
    requested: Option<(&str, &str)>,
) {
    // 后续统计回填调用不带 requested: 保留首次写入的原始请求。
    let prev_requested = result.kv.iter()
        .find(|(k, _)| k == "calib_requested").map(|(_, v)| v.clone());
    let prev_reason = result.kv.iter()
        .find(|(k, _)| k == "calib_requested_reason").map(|(_, v)| v.clone());
    result.kv.retain(|(k, _)| !k.starts_with("calib_"));
    result.set("calib_path", path);
    result.set("calib_effective", path);
    let (req, reason) = match requested {
        Some((r, why)) => (r.to_string(), why.to_string()),
        None => (
            prev_requested.unwrap_or_else(|| "legacy".to_string()),
            prev_reason.unwrap_or_else(|| "spec_missing_default_legacy".to_string()),
        ),
    };
    result.set("calib_requested", &req);
    result.set("calib_requested_reason", &reason);
    result.set_i64("calib_dark_frames", counts.0 as i64);
    result.set_i64("calib_bias_frames", counts.1 as i64);
    result.set_i64("calib_flat_frames", counts.2 as i64);
    if let Some(st) = stats {
        result.set_i64("calib_dark_subtracted", if st.dark_subtracted { 1 } else { 0 });
        result.set_i64("calib_bias_subtracted", if st.bias_subtracted { 1 } else { 0 });
        result.set_i64("calib_defects_hot", st.hot as i64);
        result.set_i64("calib_defects_cold", st.cold as i64);
        result.set_i64("calib_defects_flat", st.flat_defects as i64);
        result.set_i64("calib_defects_rejected", if st.rejected { 1 } else { 0 });
        match st.flat_corner_center {
            Some(cc) => result.set("calib_flat_corner_center", &format!("{:.4}", cc)),
            None => result.set("calib_flat_corner_center", "na"),
        }
        match st.flat_clamped {
            Some(c) => result.set_i64("calib_flat_clamped", c),
            None => result.set("calib_flat_clamped", "na"),
        }
        result.set_i64("calib_flat_smoothed", if st.flat_smoothed { 1 } else { 0 });
        result.set_i64("calib_flat_applied", if st.flat_applied { 1 } else { 0 });
        result.set_i64("calib_warning_count", st.warnings.len() as i64);
        result.set(
            "calib_warnings_b64",
            &b64_encode(st.warnings.join("\n").as_bytes()),
        );
    } else {
        // 无校准帧也恒写 (残留审计): 空串/0 与缺键可区分,
        // 对账不靠键缺失猜无警告。
        result.set_i64("calib_flat_applied", 0);
        result.set_i64("calib_warning_count", 0);
        result.set("calib_warnings_b64", "");
    }
}

/// 校准帧 Bayer 加载 (DNG 原生 / 相机 RAW LibRaw, 与亮场同口径)。
fn load_calib_bayer(path: &Path) -> Result<(dng::Probe, Vec<u16>), String> {
    if calib_is_dng(path) {
        let data = std::fs::read(path)
            .map_err(|e| format!("读取失败 ({}): {}", path.display(), e))?;
        let p = dng::probe(&data);
        if !p.supported {
            return Err(format!("不是受支持的 RAW DNG ({})", path.display()));
        }
        let bayer = dng::decode_bayer(&data, &p).map_err(|e| e.0)?;
        return Ok((p, bayer));
    }
    #[cfg(feature = "camraw")]
    {
        let (meta, kind, bayer) = crate::camraw::decode(path)?;
        if kind != 0 {
            return Err(format!(
                "数据为 {} 通道而非 Bayer 单通道 ({}), CFA 校准不支持",
                crate::camraw::kind_name(kind),
                path.display()
            ));
        }
        let p = crate::camraw::meta_to_probe(&meta)?;
        Ok((p, bayer))
    }
    #[cfg(not(feature = "camraw"))]
    {
        Err(format!(
            "校准帧为相机 RAW 但此构建未启用直读 ({}; 主机 sfcli 需 --features camraw)",
            path.display()
        ))
    }
}

/// CFA 拜耳域校准构建: 三类主帧 (传感器坐标 f32 截尾均值) ->
/// calib::build_cfa (坏点检测/subtract/flat_norm)。light_probes
/// 为全部 RAW 亮场探针, 传感器尺寸/CFA 相位须一致, 否则明确
/// 报错 (JPG 帧无拜耳域, 由调用方计数并在摘要明示跳过)。
#[allow(clippy::too_many_arguments)]
fn build_calib_cfa(
    dark: &[PathBuf],
    bias: &[PathBuf],
    flat: &[PathBuf],
    light_probes: &[dng::Probe],
    n_argb: usize,
    vignette: bool,
    dark_subtract: bool,
    bias_subtract: bool,
    prog: &mut linear::Prog,
) -> Result<
    (
        std::sync::Arc<calib::CfaCalib>,
        String,
        Option<std::sync::Arc<Vec<u32>>>,
    ),
    String,
> {
    let light = light_probes
        .first()
        .ok_or("CFA 校准需要至少一张 RAW/DNG 亮场")?;
    for (i, p) in light_probes.iter().enumerate() {
        if p.width != light.width || p.height != light.height || p.cfa_ch != light.cfa_ch {
            return Err(format!(
                "CFA 校准亮场传感器不一致: 第 {} 张 RAW 亮场 {}×{} 相位 {:?}, 基准 {}×{} 相位 {:?}; \
                 CFA 主帧只能校准同传感器帧, 请分组处理或 SF_CALIB_CFA=0 回旧 RGB 校准路径",
                i + 1, p.width, p.height, p.cfa_ch, light.width, light.height, light.cfa_ch
            ));
        }
    }
    let (w, h) = (light.width, light.height);
    let px = (w.max(0) as u64).saturating_mul(h.max(0) as u64);
    // 峰值估算 (B/px): 已保留主帧 (每类 4) + 建主帧瞬时
    // (sum4+max2+min2+输出4+当前帧 Bayer2+文件字节约2) + 坏点标记1
    let retained = 4 * (!dark.is_empty() as u64 + !bias.is_empty() as u64 + !flat.is_empty() as u64);
    let peak = px.saturating_mul(retained + 17);
    let budget = calib_mem_budget();
    if peak > budget {
        return Err(format!(
            "CFA 校准内存不足: {}×{} 峰值估算约 {} MiB, 超过预算 {} MiB。\
             可行降法: 减少校准种类 (如只选平场)、或确认设备内存充足时调高 SF_CALIB_MEM_BUDGET_MB 重试。",
            w, h, peak / (1024 * 1024), budget / (1024 * 1024)
        ));
    }
    let mut note = format!(
        "校准路径: CFA 拜耳域逐像素 f32 (去马赛克前减暗/偏、除全分辨率平场; 实验 opt-in，calib_cfa=0 回旧 RGB 路径（默认）)\n\
         校准内存预检: 峰值估算约 {} MiB / 预算 {} MiB\n",
        peak / (1024 * 1024),
        budget / (1024 * 1024)
    );
    let mut stage = |n: usize, what: &str| {
        crate::progress::check();
        crate::progress::new_stage();
        prog(0, n as i32, &format!("正在处理{} ({} 张)…", what, n));
    };
    let master = |paths: &[PathBuf], what: &str| -> Result<Option<(Vec<f32>, dng::Probe)>, String> {
        if paths.is_empty() {
            return Ok(None);
        }
        let paths_owned: Vec<PathBuf> = paths.to_vec();
        let (m, p) = calib::master_cfa_with(
            paths_owned.len(),
            w,
            h,
            light.cfa_ch,
            what,
            |i| load_calib_bayer(&paths_owned[i]),
        )?;
        Ok(Some((m, p)))
    };
    if !dark.is_empty() { stage(dark.len(), "暗场帧"); }
    let dark_m = master(dark, "暗场")?;
    if !bias.is_empty() { stage(bias.len(), "偏置帧"); }
    let bias_m = master(bias, "偏置")?;
    if !flat.is_empty() { stage(flat.len(), "平场帧"); }
    let flat_m = master(flat, "平场")?;
    // 相机 RAW 构建期探针 (LibRaw identify) 常不报告黑电平
    // (Canon T6i 实测 0, 解码后 2048), 校准帧主帧探针来自
    // 解码故有真值。亮场黑电平未报告时按校准帧补齐, 否则
    // build_cfa 的平场扣黑/暗缩放基底与存储偏移全错位。
    let mut light_eff = light.clone();
    if light_eff.black.iter().flatten().any(|&b| b <= 0.0) {
        for m in [&dark_m, &bias_m, &flat_m] {
            if let Some((_, p)) = m {
                if p.black.iter().flatten().all(|&b| b > 0.0) {
                    light_eff.black = p.black;
                    note.push_str(&format!(
                        "校准注明: 亮场探针未报告黑电平, 按校准帧黑电平 {:.0} 校准 (同传感器口径)\n",
                        p.black[0][0]
                    ));
                    break;
                }
            }
        }
    }
    let light = &light_eff;
    // 电平警告阈值 >4DN (P8): LibRaw cblack 遮蔽像素估计逐帧抖动
    // ±3DN, 旧 1.0DN 阈值必然误报且只打印 [0][0] 看似自相矛盾。
    if light_probes.iter().any(|p| {
        (p.white_level - light.white_level).abs() > 0.01 * light.white_level
            || p.black.iter().flatten().zip(light.black.iter().flatten())
                .any(|(a, b)| *a > 0.0 && (a - b).abs() > 4.0)
    }) {
        note.push_str("校准注明: RAW 亮场间黑/白电平不一致 (可能不同机身/ISO), CFA 主帧按首帧电平校准, 请确认同机同 ISO\n");
    }
    for (what, m) in [("暗场", &dark_m), ("偏置", &bias_m), ("平场", &flat_m)] {
        if let Some((_, p)) = m {
            let black_max_diff = p
                .black
                .iter()
                .flatten()
                .zip(light.black.iter().flatten())
                .filter(|(a, b)| **a > 0.0 && **b > 0.0)
                .map(|(a, b)| (a - b).abs())
                .fold(0f64, f64::max);
            if (p.white_level - light.white_level).abs() > 0.01 * light.white_level
                || black_max_diff > 4.0
            {
                note.push_str(&format!(
                    "{}黑/白电平与亮场不一致 (black 四相位 {:.0}/{:.0}/{:.0}/{:.0} vs {:.0}/{:.0}/{:.0}/{:.0}, 最大差 {:.0} DN, white {:.0} vs {:.0}): 可能不同 ISO/机身, 校准精度受影响\n",
                    what,
                    p.black[0][0], p.black[0][1], p.black[1][0], p.black[1][1],
                    light.black[0][0], light.black[0][1], light.black[1][0], light.black[1][1],
                    black_max_diff, p.white_level, light.white_level
                ));
            }
            if p.orientation != light.orientation {
                note.push_str(&format!(
                    "{}方向与亮场不同 (EXIF {} vs {}): CFA 主帧在传感器坐标对齐, 无需旋转\n",
                    what, p.orientation, light.orientation
                ));
            }
        }
    }
    let scale = std::env::var("SF_DARK_SCALE")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(1.0);
    let (cal, defects) = calib::build_cfa(
        dark_m.map(|(m, _)| m),
        bias_m.map(|(m, _)| m),
        flat_m.map(|(m, _)| m),
        (dark.len(), bias.len(), flat.len()),
        light,
        dark_subtract,
        bias_subtract,
        scale,
    )?;
    let st = &cal.stats;
    if st.dark_subtracted {
        note.push_str(&format!(
            "主暗场相减: 已启用 ({} 张 CFA 主暗场逐像素扣除, scale={:.3}, 基底中位相位 DN={:.1}/{:.1}/{:.1}/{:.1})\n",
            dark.len(), scale,
            st.subtract_phase_median[0], st.subtract_phase_median[1],
            st.subtract_phase_median[2], st.subtract_phase_median[3]
        ));
    } else if !dark.is_empty() {
        note.push_str(&format!(
            "暗场: {} 张, 仅坏点检测 (主暗场全量相减未开启; 深空同曝光同温暗场可开 dark_subtract)\n",
            dark.len()
        ));
    }
    if st.bias_subtracted {
        note.push_str(&format!(
            "主偏置相减: 已启用 ({} 张 CFA 主偏置逐像素扣除, 基底中位相位 DN={:.1}/{:.1}/{:.1}/{:.1}{})\n",
            bias.len(),
            st.subtract_phase_median[0], st.subtract_phase_median[1],
            st.subtract_phase_median[2], st.subtract_phase_median[3],
            if dark_subtract && dark.is_empty() {
                "; 注: 已开 dark_subtract 但无暗场帧, 本次以主偏置相减代替, 暗电流/辉光未扣除"
            } else {
                ""
            }
        ));
    } else if !bias.is_empty() && st.dark_subtracted {
        // P7: 无平场时不得误报偏置用于平场扣偏置
        note.push_str(&format!(
            "偏置: {} 张, {} (亮场减暗场已含偏置, 不重复扣除)\n",
            bias.len(),
            if flat.is_empty() {
                "未单独扣除"
            } else {
                "已用于平场扣偏置"
            }
        ));
    } else if !bias.is_empty() {
        note.push_str(&format!(
            "偏置: {} 张, 主偏置相减已关闭 (bias_subtract=0; 偏置{}不减亮场{}\n",
            bias.len(),
            if flat.is_empty() { "仅坏点检测, " } else { "已用于平场扣偏置, " },
            if dark_subtract && dark.is_empty() {
                "; 已开 dark_subtract 但无暗场帧且偏置相减关闭, 本次无 subtract 扣除)"
            } else {
                ")"
            }
        ));
    }
    if !flat.is_empty() {
        note.push_str(&format!(
            "平场校正: 已启用 ({} 张 CFA 全分辨率逐像素平场, {}扣偏置后按相位均值归一; \
             相位信号均值 DN={:.0}/{:.0}/{:.0}/{:.0}, 角/中心={:.3}, 归一值 p1/p99={:.3}/{:.3}{})\n",
            flat.len(),
            if bias.is_empty() { "未" } else { "" },
            st.flat_phase_mean_signal[0], st.flat_phase_mean_signal[1],
            st.flat_phase_mean_signal[2], st.flat_phase_mean_signal[3],
            st.flat_corner_center, st.flat_norm_p01, st.flat_norm_p99,
            if st.flat_clamped > 0 {
                format!(", {} 个像素归一值钳制到 [0.05,20]", st.flat_clamped)
            } else {
                String::new()
            }
        ));
        let range = light.white_level - light.black[0][0];
        if range > 0.0 && st.flat_phase_mean_signal.iter().any(|&v| v as f64 > 0.9 * range) {
            note.push_str("平场警告: 相位信号均值接近白电平, 平场可能饱和, 归一精度受影响 (建议降低平场曝光)\n");
        }
        if st.flat_smoothed {
            note.push_str(&format!(
                "平场注明: flat_norm 图样 sigma={:.1}% 超 1%, 已同相位 3x3 平滑压图样 (低频暗角保留, 尘影边缘略抹宽)\n",
                st.flat_norm_sigma * 100.0
            ));
        }
        if vignette && light_probes.iter().any(|p| !p.gain_maps.is_empty()) {
            note.push_str("暗角增益图: 已跳过 (平场已含暗角, 防双重校正)\n");
        }
    }
    for w in &st.warnings {
        note.push_str(w);
        note.push('\n');
    }
    let total_defects = st.hot_defects + st.cold_defects + st.flat_defects;
    if st.defects_rejected {
        note.push_str(&format!(
            "坏点检测: 热 {} / 冷 {} / 平场 {} 个, 超过 1% 像是图样而非离散坏点, 未修补 (请检查校准帧)\n",
            st.hot_defects, st.cold_defects, st.flat_defects
        ));
    } else if total_defects == 0 {
        note.push_str("坏点检测: 未发现固定热/冷/平场坏点\n");
    } else {
        note.push_str(&format!(
            "坏点检测: 热 {} / 冷 {} / 平场 {} 个, 已在原始拜耳数据上用同色邻点修补 (主帧对应位置已消毒)\n",
            st.hot_defects, st.cold_defects, st.flat_defects
        ));
    }
    if n_argb > 0 {
        note.push_str(&format!(
            "校准注明: {} 张 JPG/PNG 已成像帧无拜耳域, 不做 CFA 校准 (仅 RAW 亮场校准)\n",
            n_argb
        ));
    }
    Ok((std::sync::Arc::new(cal), note, defects))
}

fn build_calib(
    dark: &[PathBuf],
    bias: &[PathBuf],
    flat: &[PathBuf],
    w: i32,
    h: i32,
    light_orientation: i32,
    vignette: bool,
    temp_dir: &Path,
    dark_subtract: bool,
    bias_subtract: bool,
    prog: &mut linear::Prog,
) -> Result<(calib::Calib, String, Option<std::sync::Arc<Vec<u32>>>, CalibDiag), String> {
    // 内存预检: 主帧是全分辨率 f32 三平面, 大像素校准 (如 50MP
    // 平场+偏置约 1.2 GB) 此前无任何判断, 可能被系统杀掉。
    // 条带 samples 已封顶、校准本身单线程, 无并行可降; 超预算
    // 直接明确报错并给出可行的降法, 不静默冒险。
    let defects_stage = !dark.is_empty() || !bias.is_empty();
    let bias_master = !bias.is_empty() && !flat.is_empty();
    let peak = calib_peak_estimate(w, h, defects_stage, bias_master, !flat.is_empty(), dark_subtract);
    let budget = calib_mem_budget();
    if peak > budget {
        return Err(format!(
            "校准帧内存不足: {}×{} 校准峰值估算约 {} MiB, 超过预算 {} MiB。\
             可行降法: 只选平场不选偏置 (省一份主帧约 {} MiB)、\
             或只选暗场/偏置做坏点修补、不选平场; \
             确认设备内存充足时可调高预算重试。",
            w,
            h,
            peak / (1024 * 1024),
            budget / (1024 * 1024),
            (w.max(0) as u64 * h.max(0) as u64 * 12) / (1024 * 1024)
        ));
    }
    let mut stage = |n: usize, what: &str| {
        crate::progress::check();
        crate::progress::new_stage();
        prog(0, n as i32, &format!("正在处理{} ({} 张)…", what, n));
    };
    // 校准帧源工厂: 整组 DNG 走 DngSource, 整组相机 RAW 走 camraw
    // 帧源 (同一 LinearSource 口径); 组内混合明确报错。
    let master = |paths: &[PathBuf], what: &str| -> Result<([Vec<f32>; 3], String), String> {
        // 校准帧拍摄方向与亮场不同时 display 尺寸互换或同尺寸旋转
        // (M42 偏置竖拍 orientation=8、亮场横拍): 按校准帧 display
        // 尺寸建主帧, 再变换到亮场显示方向逐像素对齐, 不再直接报错
        // 或静默错位。期望尺寸由传感器尺寸 (亮场 display 反推) 与
        // 校准方向唯一确定, 不符仍明确报错。混合校准组以此为画布
        // 逐帧归一 (方向/尺寸不一的校准帧不再整组拒绝)。
        let ori = calib_orientation(&paths[0]);
        let (sensor_w, sensor_h) = if light_orientation >= 5 { (h, w) } else { (w, h) };
        let (exp_w, exp_h) = if ori >= 5 { (sensor_h, sensor_w) } else { (sensor_w, sensor_h) };
        let (mut s, guard, cache_note) = calib_source(paths, vignette, temp_dir, (exp_w, exp_h))
            .map_err(|e| format!("{}: {}", what, e))?;
        let (sw, sh) = (s.width(), s.height());
        let m = if sw == exp_w && sh == exp_h {
            calib::master_robust_mean(s.as_mut(), sw, sh)
                .map(|m| calib::reorient_master(m, sw, sh, ori, light_orientation))
        } else {
            Err(format!("校正帧尺寸 {}×{} 与星空帧 {}×{} 不一致", sw, sh, w, h))
        }
        .map_err(|e| format!("{}: {}", what, e));
        drop(s);
        drop(guard);
        let note = if cache_note.is_empty() {
            String::new()
        } else {
            format!("校准帧{}", cache_note)
        };
        m.map(|m| (m, note))
    };
    let mut cal = calib::Calib::empty(w, h);
    let mut note = format!(
        "校准路径: 旧 RGB 路径 (去马赛克后 f16 暗场 + 16px 粗平场; calib_cfa=1 可开 CFA 拜耳域逐像素（实验 opt-in）)\n校准内存预检: 峰值估算约 {} MiB / 预算 {} MiB\n",
        peak / (1024 * 1024),
        budget / (1024 * 1024)
    );
    let mut defects = None;
    let mut diag = CalibDiag::default();
    let (src, what) = if !dark.is_empty() { (dark, "暗场") } else { (bias, "偏置") };
    if !src.is_empty() {
        stage(src.len(), &format!("{}帧", what));
        let d = find_calib_defects(src, w, h).map_err(|e| format!("{}帧: {}", what, e))?;
        let state = if d.rejected {
            "超过 1% 的像素异常, 像是噪声而非固定坏点 (请检查是否盖好镜头盖), 未修补".to_string()
        } else if d.list.is_empty() {
            "未发现固定热像素, 画面不变".to_string()
        } else {
            format!("找到 {} 个固定热像素, 已在原始数据上用同色邻点修补", d.list.len())
        };
        note.push_str(&format!("{}校正: {} 张, {}\n", what, src.len(), state));
        diag.hot = d.list.len();
        diag.rejected = d.rejected;
        if !d.rejected && !d.list.is_empty() {
            defects = Some(std::sync::Arc::new(d.list));
        }
    }
    let bias_m = if bias.is_empty() || flat.is_empty() {
        None
    } else {
        stage(bias.len(), "偏置帧");
        let (m, cache_note) = master(bias, "偏置帧")?;
        note.push_str(&cache_note);
        Some(m)
    };
    if dark_subtract && dark.is_empty() && !bias_subtract {
        note.push_str("校准注明: 已开 dark_subtract 但无暗场帧且主偏置相减已关闭 (bias_subtract=0), 本次无 subtract 扣除\n");
    } else if dark_subtract {
        // 主暗场全量相减: 优先暗场主帧 (含偏置+暗电流+辉光), 无暗场
        // 时用偏置主帧 (只扣偏置图样)。鲁棒主帧与平场同口径。
        let (paths, what) = if !dark.is_empty() { (dark, "暗场") } else { (bias, "偏置") };
        stage(paths.len(), &format!("{}主帧", what));
        let (m, cache_note) = master(paths, &format!("{}帧", what))?;
        note.push_str(&cache_note);
        let scale = std::env::var("SF_DARK_SCALE").ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(1.0);
        let base = cal.set_dark_full(&m, scale);
        if what == "暗场" {
            diag.dark_subtracted = true;
        } else {
            diag.bias_subtracted = true;
        }
        note.push_str(&format!(
            "主{}相减: 已启用 ({} 张鲁棒主帧全量扣除, scale={:.3}, 基底中位 R/G/B={:.5}/{:.5}/{:.5}; 坏点修补照常{})\n",
            what, paths.len(), scale, base[0], base[1], base[2],
            if what == "偏置" {
                "; 注: 已开 dark_subtract 但无暗场帧, 本次以主偏置相减代替, 暗电流/辉光未扣除"
            } else {
                ""
            }
        ));
        // P4 错选守卫: 正常暗/偏基底中位约 0.001 量级, 选成平场/
        // 亮场时 0.05-0.08 (排查实测), >0.02 警告不静默。
        let worst = base.iter().fold(f32::MIN, |a, &b| a.max(b));
        if worst > 0.02 {
            diag.warnings.push(format!(
                "校准警告: 主{}基底中位 {:.4} 异常高 (>0.02), {}帧可能选错 (如选成平场/亮场或已饱和), 请检查校准帧",
                what, worst, what
            ));
        }
    }
    // P7: legacy 偏置语义明示 (永不单独减亮场, 只扣平场/坏点;
    // ds1 无暗场时以主偏置相减代替已在上注明)
    if !bias.is_empty() && !diag.bias_subtracted {
        note.push_str(&format!(
            "偏置: {} 张, {} (legacy 路径偏置不单独扣除亮场{}\n",
            bias.len(),
            if flat.is_empty() {
                "仅坏点检测"
            } else {
                "已用于平场扣偏置"
            },
            if diag.dark_subtracted {
                ", 减暗场已含偏置)"
            } else {
                ")"
            }
        ));
    }
    if !flat.is_empty() {
        stage(flat.len(), "平场帧");
        let (fm, cache_note) = master(flat, "平场帧")?;
        note.push_str(&cache_note);
        let fst = cal.set_flat(&fm, bias_m.as_ref());
        // P5: 平场全无效 (全黑/选成偏置帧) 不静默中性化报已启用,
        // 与 CFA 同输入报错对齐。
        if fst.valid_frac <= 0.0 {
            return Err("平场信号全无效 (扣偏置后无正信号格): 平场可能全黑或选成了偏置/暗场帧; 请检查平场曝光与帧组, 或去掉平场帧。".into());
        }
        diag.flat_applied = fst.valid_frac > 0.0;
        diag.flat_corner_center = fst.corner_center;
        if let Some(cc) = fst.corner_center {
            if cc < 0.80 {
                diag.warnings.push(format!(
                    "平场警告: 平场角/中心={:.3} (<0.80), 角衰减过深, 可能选错平场或与亮场暗角不一致致角部过校正, 请确认平场光源/几何与拍摄一致",
                    cc
                ));
            }
        }
        note.push_str(&format!(
            "平场校正: 已启用 ({} 张平场, 鲁棒主帧 + 16 px 粗网格增益{}\n",
            flat.len(),
            match fst.corner_center {
                Some(cc) => format!(", 角/中心={:.3})", cc),
                None => ")".to_string(),
            }
        ));
    }
    // P2 张数警告 (legacy 同口径)
    for (what, n) in [("暗场", dark.len()), ("偏置", bias.len()), ("平场", flat.len())] {
        if n == 1 || n == 2 {
            diag.warnings.push(format!(
                "校准警告: {}只有 {} 张, 主帧图样噪声大, 建议至少 8 张同条件校准帧",
                what, n
            ));
        }
    }
    if diag.hot > 20_000 {
        diag.warnings.push(format!(
            "校准警告: 坏点 {} 个异常多, 可能是校准帧张数不足/噪声过大而非真坏点, 请增加校准帧或检查帧组",
            diag.hot
        ));
    }
    for w in &diag.warnings {
        note.push_str(w);
        note.push('\n');
    }
    Ok((cal, note, defects, diag))
}

fn finish_linear(
    result: &mut JobResult,
    mut r: linear::LinResult,
    out_prefix: &str,
) -> Result<(), String> {
    let (w, h) = (r.w, r.h);
    result.set_i64("w", w as i64);
    result.set_i64("h", h as i64);
    // v3.1.4-diag: 摘要在函数末尾组装 (诊断模式首行 + 引擎摘要 +
    // 耗时末行), 需先完成平面物化以计入导出耗时, 故不在此处写。
    result.set_i64("valid", r.valid_frames as i64);
    // 实际重采样核恒写 (含 drizzle/none), requested 带来源。
    result.set("interp_kernel", &r.interp_kernel);
    result.set("interp_kernel_requested", &r.interp_kernel_requested);
    if r.drizzle_scale > 0.0 {
        result.set("drizzle_scale", &format!("{:.2}", r.drizzle_scale));
        result.set("drizzle_pixfrac", &format!("{:.2}", r.drizzle_pixfrac));
        result.set("drizzle_jitter_std_x", &format!("{:.3}", r.drizzle_jitter_std[0]));
        result.set("drizzle_jitter_std_y", &format!("{:.3}", r.drizzle_jitter_std[1]));
        result.set_i64("drizzle_phase_bins", r.drizzle_phase_bins as i64);
    }
    // SPCC diag 恒写 (残留审计, 与 HDR 口径一致): 关时
    // requested=0/effective=0, 不靠缺键猜未开。
    result.set_i64("spcc_requested", if r.spcc_requested { 1 } else { 0 });
    let spcc_effective = r.spcc_requested
        && (r.spcc_label == "gaia-bprp-regression"
            || r.spcc_label == "approx-starcolor-not-spcc");
    result.set_i64("spcc_effective", if spcc_effective { 1 } else { 0 });
    result.set("spcc_unavailable_reason", &r.spcc_unavailable_reason);
    if !r.spcc_label.is_empty() {
        result.set("spcc_label", &r.spcc_label);
        result.set_i64("spcc_solved", if r.spcc_solved { 1 } else { 0 });
        result.set("spcc_gain_r", &format!("{:.5}", r.spcc_gains[0]));
        result.set("spcc_gain_b", &format!("{:.5}", r.spcc_gains[2]));
        result.set_i64("spcc_n_stars", r.spcc_n_stars as i64);
        result.set_i64("spcc_inliers", r.spcc_inliers as i64);
        result.set("spcc_resid_med_px", &format!("{:.3}", r.spcc_resid_med_px));
    }
    result.set_i64("skipped", r.skipped_frames as i64);
    // HDR diag (恒写, 关时 requested=0): 界面/对账据此区分
    // 未开 / 开了未检出包围 / 已生效, 不靠摘要文案猜。
    // 检测路径 diag (恒写): linear-hires / gamma-proxy + 代理尺寸/
    // 星数范围/形状·饱和剔除/分峰净增, 对账不靠摘要文案猜。
    result.set("detect_path", if r.detect_path.is_empty() { "unknown" } else { &r.detect_path });
    result.set_i64("detect_pw", r.detect_pw as i64);
    result.set_i64("detect_ph", r.detect_ph as i64);
    result.set_i64("detect_stars_min", r.detect_stars_min as i64);
    result.set_i64("detect_stars_max", r.detect_stars_max as i64);
    result.set_i64("detect_rejected_shape", r.detect_rejected_shape as i64);
    result.set_i64("detect_rejected_sat", r.detect_rejected_sat as i64);
    result.set_i64("detect_split_added", r.detect_split_added as i64);
    // 筛片 diag 恒写 (screen=0 时 na, 不靠缺键猜)
    result.set("frame_score", if r.frame_score.is_empty() { "na" } else { &r.frame_score });
    result.set("frame_action", if r.frame_action.is_empty() { "na" } else { &r.frame_action });
    result.set("exclude_reason", if r.exclude_reason.is_empty() { "na" } else { &r.exclude_reason });
    result.set("score_baseline", if r.score_baseline.is_empty() { "na" } else { &r.score_baseline });
    result.set("screen_counts", if r.screen_counts.is_empty() { "na" } else { &r.screen_counts });
    result.set("screen_undo", &r.screen_undo_diag);
    result.set_i64("screen_history_requested", if r.screen_history_requested { 1 } else { 0 });
    result.set_i64("screen_history_effective", if r.screen_history_effective { 1 } else { 0 });
    result.set("screen_history_reason", &r.screen_history_reason);
    result.set("screen_history_score", &format!("{:.4}", r.screen_history_score));
    // 背景提取 diag 恒写 (未请求 requested=0, 不靠缺键猜)
    result.set_i64("bg_extract_requested", if r.bg_extract_requested { 1 } else { 0 });
    result.set_i64("bg_extract_effective", if r.bg_extract_effective { 1 } else { 0 });
    result.set("bg_extract_diag", if r.bg_extract_diag.is_empty() { "na" } else { &r.bg_extract_diag });
    // 缩星候选 diag 恒写 (未请求 requested=0, 不靠缺键猜)
    result.set_i64("star_shrink_requested", if r.star_shrink_requested { 1 } else { 0 });
    result.set_i64("star_shrink_effective", if r.star_shrink_effective { 1 } else { 0 });
    result.set("star_shrink_reason", &r.star_shrink_reason);
    result.set("star_shrink_diag", if r.star_shrink_diag.is_empty() { "na" } else { &r.star_shrink_diag });
    result.set_i64("s1exceed_requested", if r.s1exceed_requested { 1 } else { 0 });
    result.set_i64("s1exceed_effective", if r.s1exceed_effective { 1 } else { 0 });
    result.set("s1exceed_reason", &r.s1exceed_reason);
    result.set("s1exceed_diag", if r.s1exceed_diag.is_empty() { "na" } else { &r.s1exceed_diag });
    result.set_i64("ai_denoise_requested", if r.ai_denoise_requested { 1 } else { 0 });
    result.set_i64("ai_denoise_effective", if r.ai_denoise_effective { 1 } else { 0 });
    result.set("ai_denoise_reason", &r.ai_denoise_reason);
    result.set("ai_denoise_diag", if r.ai_denoise_diag.is_empty() { "na" } else { &r.ai_denoise_diag });
    result.set("ai_chain_diag", if r.ai_chain_diag.is_empty() {
        "order=nox>denoise_starless>shrink_stars>recompose denoise_eff=0 shrink_eff=0 base=starless agg=global_scalar denoise_changed=0.000% shrink_changed=0.000% total_changed=0.000% changed_def=luma299_587_114_gt1dn_per_pixel any_changed=0.000% r_changed=0.000% g_changed=0.000% b_changed=0.000% rgb_signed_mean_dn=0.000/0.000/0.000 channel_def=any_rgb_gt1dn_per_pixel_total"
    } else { &r.ai_chain_diag });
    result.set_i64("hdr_requested", if r.hdr_requested { 1 } else { 0 });
    result.set_i64("hdr_effective", if r.hdr_effective { 1 } else { 0 });
    result.set("hdr_groups_b64", &b64_encode(r.hdr_groups.as_bytes()));
    result.set("hdr_gain_min", &format!("{:.4}", r.hdr_gain_min));
    result.set("hdr_gain_max", &format!("{:.4}", r.hdr_gain_max));
    result.set_i64("hdr_gain_exif_frames", r.hdr_gain_exif as i64);
    result.set_i64("hdr_gain_flux_frames", r.hdr_gain_flux as i64);
    // 被跳过帧的人话原因: 每行一条 "<显示名>：<原因>", base64 传输 (含中文与换行)。
    result.set(
        "skipped_reasons_b64",
        &b64_encode(
            r.skipped_reasons
                .iter()
                .map(|(_, why)| why.clone())
                .collect::<Vec<_>>()
                .join("\n")
                .as_bytes(),
        ),
    );
    result.set(
        "skipped_indices",
        &r.skipped_indices
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(","),
    );
    result.set("frame_sources", &r.frame_sources.join(","));
    result.set_i64("meteor_changed", r.meteor_changed as i64);
    result.set_i64("weak_changed", r.meteor_weak_changed as i64);
    result.set_i64("meteor_enhance_level", r.meteor_enhance_level as i64);
    result.set_i64("meteor_enhance_planned", r.meteor_enhance_planned as i64);
    result.set_i64("meteor_enhance_applied_px", r.meteor_enhance_applied_px);
    result.set_i64("weak_candidates", r.weak_candidates as i64);
    result.set_i64("weak_kept", r.weak_kept_components as i64);
    result.set_i64("weak_rejected", r.weak_rejected_components as i64);
    result.set("clip_applied", if r.purity_clip_applied { "1" } else { "0" });
    result.set("reject_path", &r.reject_path);
    // v70: 拒绝路径 requested/effective 明示, 不静默
    result.set(
        "reject_requested",
        if std::env::var("SF_REJECT_MODE").map(|v| v == "1").unwrap_or(false) {
            "winsorized"
        } else {
            "legacy(default)"
        },
    );
    result.set(
        "reject_effective",
        if r.reject_path.starts_with("winsorized") {
            "winsorized"
        } else if r.reject_path.is_empty() {
            "none"
        } else {
            "legacy"
        },
    );
    result.set_i64("reject_kept", r.reject_kept as i64);
    result.set_i64("reject_rejected", r.reject_rejected as i64);
    result.set_i64("clip_reconstructed", r.clip_reconstructed as i64);
    result.set_i64("star_clip_reconstructed", r.star_clip_reconstructed as i64);
    result.set_i64("star_clip_cores", r.star_clip_cores as i64);
    result.set_i64("cascade_reconstructed", r.cascade_reconstructed as i64);
    result.set_i64("cascade_cores", r.cascade_cores as i64);
    result.set_i64("diffuse_lifted", r.diffuse_lifted as i64);
    result.set_i64("diffuse_blobs", r.diffuse_blobs as i64);
    result.set_i64("spike_cleaned", r.spike_cleaned as i64);
    result.set_i64("fp_flagged", r.fp_flagged as i64);
    result.set_i64("chroma_managed_px", r.chroma_managed_px);
    result.set_i64("chroma_frames_normalized", r.chroma_frames as i64);
    result.set_i64("store_peak_bytes", r.store_peak_bytes);
    if !r.checkpoint_unavailable.is_empty() {
        result.set("checkpoint_unavailable_b64", &b64_encode(r.checkpoint_unavailable.as_bytes()));
    }
    // 帧信息 (供测试口径核对): idx,stars,level,ok,residual,chained,poly,cubic,pairs,raw
    let frames_str = r
        .frames
        .iter()
        .map(|f| {
            format!(
                "{},{},{},{},{:.4},{},{},{},{},{}",
                f.index,
                f.star_count,
                f.level,
                if f.ok { 1 } else { 0 },
                if f.median_residual.is_nan() {
                    -1.0
                } else {
                    f.median_residual
                },
                if f.chained { 1 } else { 0 },
                if f.poly { 1 } else { 0 },
                if f.cubic { 1 } else { 0 },
                f.pair_count,
                if f.raw { 1 } else { 0 }
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    result.set("frames", &frames_str);
    // 对齐模型诊断: idx:三阶码:旧中位:三阶中位:场旧中位:场新中位:场码
    let adbg = r
        .frames
        .iter()
        .filter_map(|f| {
            f.transform.as_ref().filter(|t| t.dbg[0].is_finite()).map(|t| {
                format!(
                    "{}:{}:{:.3}:{:.3}:{:.3}:{:.3}:{}",
                    f.index, t.dbg[0] as i32, t.dbg[1], t.dbg[2], t.dbg[3], t.dbg[4], t.dbg[5] as i32
                )
            })
        })
        .collect::<Vec<_>>()
        .join(";");
    result.set("align_model_dbg", &adbg);
    let edbg = r
        .frames
        .iter()
        .filter_map(|f| {
            f.transform.as_ref().filter(|t| t.edge_dbg[0].is_finite()).map(|t| {
                format!("{}:{}:{:.3}:{:.3}:{}:{}:{:.3}", f.index, t.edge_dbg[0] as i32, t.edge_dbg[1], t.edge_dbg[2], t.edge_dbg[3] as i32, t.edge_dbg[4] as i32, t.edge_dbg[5])
            })
        })
        .collect::<Vec<_>>()
        .join(";");
    result.set("edge_dbg", &edbg);
    // 分区对齐残差 (诊断): idx:v1,...,v9 (3×3 行主序, 上→下; - = 样本不足)
    let region_str = r
        .frames
        .iter()
        .filter(|f| f.region_resid.len() == 9)
        .map(|f| {
            let v: Vec<String> = f
                .region_resid
                .iter()
                .map(|x| if x.is_finite() { format!("{:.2}", x) } else { "-".to_string() })
                .collect();
            format!("{}:{}", f.index, v.join(","))
        })
        .collect::<Vec<_>>()
        .join(";");
    result.set("region_resid", &region_str);
    // 物化产物文件 (计时入导出段)
    let t_mat = std::time::Instant::now();
    let store = r.store.as_mut().ok_or("结果缺少 store")?;
    let argb_path = format!("{}.argb", out_prefix);
    copy_plane_i(store, r.argb_plane, w, h, Path::new(&argb_path))?;
    result.set("argb_file", &argb_path);
    if !r.trails.is_empty() && !r.trail_patch.is_empty() {
        let path = format!("{}.trails", out_prefix);
        std::fs::write(&path, &r.trail_patch).map_err(|e| format!("写轨迹补丁失败: {}", e))?;
        result.set("trail_patch", &path);
        // 每行: 序号 \t 是否飞机卫星 \t 依据 \t 长度 \t 照片 \t 帧号 \t
        // p0x \t p0y \t p1x \t p1y \t head(0/1/-1) \t head_ratio
        let list: Vec<String> = r
            .trails
            .iter()
            .enumerate()
            .map(|(k, t)| format!(
                "{}\t{}\t{}\t{:.0}\t{}\t{}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}\t{:.2}",
                k, t.craft as i32, t.why, t.len, t.name, t.frame,
                t.p0.0, t.p0.1, t.p1.0, t.p1.1, t.head, t.head_ratio))
            .collect();
        result.set("trails_b64", &b64_encode(list.join("\n").as_bytes()));
        let meteor_n = r.trails.iter().filter(|t| !t.craft).count();
        let head_known = r.trails.iter().filter(|t| !t.craft && t.head >= 0).count();
        result.set("meteor_video_trails", &meteor_n.to_string());
        result.set("meteor_video_head_known", &head_known.to_string());
        result.set("meteor_video_craft_excluded",
            &(r.trails.len() - meteor_n).to_string());
    }
    if r.growth_plane >= 0 && r.growth_base_plane >= 0 {
        let gp = format!("{}.growth", out_prefix);
        copy_plane_h(store, r.growth_plane, w, h, Path::new(&gp))?;
        result.set("growth_file", &gp);
        let bp = format!("{}.growthbase", out_prefix);
        copy_plane_i(store, r.growth_base_plane, w, h, Path::new(&bp))?;
        result.set("growth_base_file", &bp);
        result.set("growth_frames", &r.valid_frames.to_string());
    }
    if r.lin16_planes[0] >= 0 {
        let names = ["lin16r", "lin16g", "lin16b"];
        for c in 0..3 {
            let p = format!("{}.{}", out_prefix, names[c]);
            copy_plane_h(store, r.lin16_planes[c], w, h, Path::new(&p))?;
            result.set(names[c], &p);
        }
    }
    if r.lin32_planes[0] >= 0 {
        let names = ["lin32r", "lin32g", "lin32b"];
        for c in 0..3 {
            let p = format!("{}.{}", out_prefix, names[c]);
            copy_plane_f(store, r.lin32_planes[c], w, h, Path::new(&p))?;
            result.set(names[c], &p);
        }
    }
    if r.disp16_planes[0] >= 0 {
        let names = ["disp16r", "disp16g", "disp16b"];
        for c in 0..3 {
            let p = format!("{}.{}", out_prefix, names[c]);
            copy_plane_h(store, r.disp16_planes[c], w, h, Path::new(&p))?;
            result.set(names[c], &p);
        }
    }
    if r.weak_mask_plane >= 0 {
        let p = format!("{}.weakmask", out_prefix);
        copy_plane_b(store, r.weak_mask_plane, w, h, Path::new(&p))?;
        result.set("weakmask_file", &p);
    }
    // v3.1.4-diag: 摘要组装 (诊断模式首行自报, 纯文案前置, 不经任何
    // 数值路径; 与 §25.7 的文案分支同性质, 数值中性由产物逐字节
    // 一致证明) + 耗时末行。导出 = 引擎 16 位快照 + 本层平面物化;
    // 总计 = stack 主体 + 物化。保存时的 PNG16/_view 编码在独立
    // export 任务中另行计时 (其 result 的 phase_timing 键), 不在此行。
    let mat_secs = t_mat.elapsed().as_secs_f64();
    let export_secs = r.phase_export + mat_secs;
    let total_secs = r.phase_total + mat_secs;
    let mut timing_line = if r.phase_trails {
        format!(
            "耗时: 解码 {:.1}s｜导出 {:.1}s｜总计 {:.1}s (星轨模式不分阶段)",
            r.phase_decode, export_secs, total_secs
        )
    } else {
        format!(
            "耗时: 解码 {:.1}s｜检测 {:.1}s｜对齐 {:.1}s｜累积 {:.1}s (叠加 {:.1}s / 融合前背景 {:.1}s / 主档流星 {:.1}s / 弱信号 {:.1}s)｜后期 {:.1}s (MW {:.1}s / 色度 {:.1}s / 重建 {:.1}s / 纯净 {:.1}s / 拉平 {:.1}s / 尖峰 {:.1}s / 调性 {:.1}s / 地面合成 {:.1}s)｜导出 {:.1}s｜总计 {:.1}s",
            r.phase_decode, r.phase_detect, r.phase_align, r.phase_accum,
            r.phase_accum_pass, r.phase_fuse_bg, r.phase_fuse_main, r.phase_fuse_weak,
            r.phase_post, r.phase_mw, r.phase_chroma, r.phase_recon,
            r.phase_purity, r.phase_flat, r.phase_spike, r.phase_tone, r.phase_ground,
            export_secs, total_secs
        )
    };
    // v3.1.7 小修④: 自检秒数在耗时行单独标注, 不计入总计
    // (phase_timing 自 v3.1.7 起为纯引擎口径, SELFCHECK_SPEC §2.10)
    if r.selfcheck_secs > 0.0 {
        timing_line.push_str(&format!("（自检 {:.1}s 不计入总计）", r.selfcheck_secs));
    }
    let spcc_line = if r.spcc_label.is_empty() {
        String::new()
    } else {
        format!(
            "SPCC: {} (requested=1 effective={} reason={} 解算={}, 测光星={}, 内点={}, 增益 R={:.3} B={:.3})\n",
            r.spcc_label,
            if r.spcc_label == "gaia-bprp-regression"
                || r.spcc_label == "approx-starcolor-not-spcc" { 1 } else { 0 },
            if r.spcc_unavailable_reason.is_empty() { "-" } else { &r.spcc_unavailable_reason },
            if r.spcc_solved {
                "是"
            } else if r.spcc_label.starts_with("spcc-failed") {
                "否, 未校准"
            } else {
                "否, 近似回退"
            },
            r.spcc_n_stars, r.spcc_inliers, r.spcc_gains[0], r.spcc_gains[2]
        )
    };
    let summary = format!("{}{}{}{}\n", diag_summary_line(), spcc_line, r.summary, timing_line);
    result.set("summary_b64", &b64_encode(summary.as_bytes()));
    result.set("phase_timing", &timing_line);
    // v3.1.6 线三: 自检 JSON 随结果带回 (Java 存储/对照/判定)。
    // 线性模式由引擎在组装末端算好 (含 disabled); 星轨模式与
    // 未产出时在此补 unsupported_mode。
    let sc_json = if !r.selfcheck_json.is_empty() {
        r.selfcheck_json.clone()
    } else if r.phase_trails {
        "{\"status\":\"unsupported_mode\"}".to_string()
    } else {
        "{\"status\":\"unsupported_mode\"}".to_string()
    };
    result.set("selfcheck_b64", &b64_encode(sc_json.as_bytes()));
    Ok(())
}

// ---------- 窄带 SHO/HOO + 彗星双栈 (第三梯队 11, MVP) ----------
//
// 编排层: 每组/每栈复用既有 job_stack (纯天空档 + 线性主图口径),
// 取其 lin16 线性快照 (值 = 线性*4096, 钳 [0,16)) 做通道主图,
// 再经 nbcomet 做配准/映射/蒙版替换合成。默认关: 只有显式
// job=sho / job=comet 才进入, 既有 job=stack 路径逐字节不变。
// 检查点不进子栈 (多组/双栈的续算语义未设计, MVP 明说)。

use crate::nbcomet::{self, Plane};

/// 子栈 spec: 克隆父 spec 的通用键, 剥掉检查点/蒙版/排除区等
/// 只对单组地景有意义的键, 强制线性主图口径。
fn sub_stack_spec(
    spec: &Spec,
    frames: Vec<(String, String)>,
    out_prefix: &str,
    remove_gradient: bool,
    frame_offsets: Option<&str>,
) -> Spec {
    let mut kv = spec.kv.clone();
    for k in [
        "job", "out_prefix", "checkpoint_task_id", "checkpoint_source_fingerprint",
        "checkpoint_request_fingerprint", "checkpoint_dir", "mask_paint_file",
        "mask_paint_w", "mask_paint_h", "mask_paint_format", "mask_paint_weight",
        "semantic_mask_file", "excl_disc", "excl_aspect", "names_b64",
        "horizon_offset", "frame_offsets",
    ] {
        kv.remove(k);
    }
    let forced: [(&str, &str); 13] = [
        ("mode", "1"),               // 纯天空对齐
        ("meteor", "0"),             // 流星融合不进通道/双栈主图
        ("mw", "0"),                 // 银河增强会改通道结构
        ("enhance", "0"),
        ("export_float", "1"),       // 要 lin16 线性快照
        ("sky_flatten", "0"),
        ("chroma_manage", "0"),      // 色度治理会串通道
        ("spike_clean", "0"),
        ("clip_reconstruct", "0"),
        ("ground_denoise", "0"),
        ("selfcheck", "0"),
        ("remove_gradient", if remove_gradient { "1" } else { "0" }),
        ("out_prefix", out_prefix),
    ];
    for (k, v) in forced {
        kv.insert(k.to_string(), v.to_string());
    }
    if let Some(off) = frame_offsets {
        kv.insert("frame_offsets".to_string(), off.to_string());
    }
    Spec { kv, frames, group_frames: Vec::new() }
}

fn run_sub_stack(
    spec: &Spec,
    frames: Vec<(String, String)>,
    out_prefix: &str,
    remove_gradient: bool,
    frame_offsets: Option<&str>,
    label: &str,
    prog: JobProg,
) -> Result<JobResult, String> {
    let sub = sub_stack_spec(spec, frames, out_prefix, remove_gradient, frame_offsets);
    let mut result = JobResult::new();
    let mut prog2 = |d: i32, t: i32, s: &str| prog(d, t, &format!("[{}] {}", label, s));
    job_stack(&sub, &mut result, &mut prog2)
        .map_err(|e| format!("{}子栈失败: {}", label, e))?;
    Ok(result)
}

fn result_get<'a>(r: &'a JobResult, k: &str) -> Option<&'a str> {
    r.kv.iter().rev().find(|(kk, _)| kk == k).map(|(_, v)| v.as_str())
}

fn read_u16_plane(path: &str, w: i32, h: i32) -> Result<Vec<u16>, String> {
    let data = std::fs::read(path).map_err(|e| format!("读平面 {} 失败: {}", path, e))?;
    let n = (w as usize) * (h as usize);
    if data.len() != n * 2 {
        return Err(format!("平面 {} 长度 {} 与 {}x{} 不符", path, data.len(), w, h));
    }
    Ok(data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
}

/// 从子栈结果取线性主图平面: sel = r/g/b/lum, 值 = lin16/4096。
fn master_plane(r: &JobResult, sel: &str) -> Result<Plane, String> {
    let w: i32 = result_get(r, "w").and_then(|v| v.parse().ok()).ok_or("子栈结果缺 w")?;
    let h: i32 = result_get(r, "h").and_then(|v| v.parse().ok()).ok_or("子栈结果缺 h")?;
    let read = |key: &str| -> Result<Vec<f32>, String> {
        let path = result_get(r, key).ok_or_else(|| format!("子栈结果缺 {} (export_float 未生效?)", key))?;
        Ok(read_u16_plane(path, w, h)?.iter().map(|&q| q as f32 / 4096.0).collect())
    };
    let v = match sel {
        "r" => read("lin16r")?,
        "g" => read("lin16g")?,
        "b" => read("lin16b")?,
        "lum" => {
            let (r, g, b) = (read("lin16r")?, read("lin16g")?, read("lin16b")?);
            r.iter().zip(&g).zip(&b).map(|((a, b), c)| (a + b + c) / 3.0).collect()
        }
        other => return Err(format!("平面选择无效: {} (r/g/b/lum)", other)),
    };
    Plane::new(w, h, v)
}

fn master_rgb(r: &JobResult) -> Result<[Plane; 3], String> {
    Ok([master_plane(r, "r")?, master_plane(r, "g")?, master_plane(r, "b")?])
}

/// 合成产物写出: 与 job=stack 同键名 (argb_file/lin16*/disp16*),
/// 壳的 Result 解析与导出通路可直接复用。export_float=1 时另写
/// fr/fg/fb f32 平面 (SHO 扣背景后的负值只在 float 里保留)。
fn write_compose_outputs(
    result: &mut JobResult,
    rgb: &[Plane; 3],
    out_prefix: &str,
    export_float: bool,
) -> Result<(), String> {
    let (w, h) = (rgb[0].w, rgb[0].h);
    result.set_i64("w", w as i64);
    result.set_i64("h", h as i64);
    // 显示拉伸先扣每通道背景中位: 彗星合成保留线性背景台座,
    // 不扣时 asinh 把背景抬成灰雾 (合成面板实测); SHO 已扣背景,
    // 中位≈0 不受影响。lin16/float 仍写原始线性值。
    let bg: [f32; 3] = [0, 1, 2].map(|c| nbcomet::bg_stats(&rgb[c]).0);
    let disp_rgb: [Plane; 3] = [0, 1, 2].map(|c| {
        let mut p = rgb[c].clone();
        for v in p.v.iter_mut() {
            *v -= bg[c];
        }
        p
    });
    let (white, soft) = nbcomet::auto_stretch(&disp_rgb);
    result.set("stretch_white", &format!("{:.6}", white));
    result.set("stretch_soft", &format!("{:.6}", soft));
    let n = (w * h) as usize;
    let mut argb = Vec::with_capacity(n * 4);
    for j in 0..n {
        let mut px: i32 = 0xFF << 24;
        for c in 0..3 {
            let t = nbcomet::stretch_value(disp_rgb[c].v[j], white, soft);
            px |= (((t * 255.0).round() as i32) & 0xFF) << (16 - 8 * c);
        }
        argb.extend_from_slice(&px.to_le_bytes());
    }
    let argb_path = format!("{}.argb", out_prefix);
    std::fs::write(&argb_path, &argb).map_err(|e| format!("写 argb 失败: {}", e))?;
    result.set("argb_file", &argb_path);
    let lin_names = ["lin16r", "lin16g", "lin16b"];
    let disp_names = ["disp16r", "disp16g", "disp16b"];
    let float_names = ["fr", "fg", "fb"];
    for c in 0..3 {
        let mut lin = Vec::with_capacity(n * 2);
        let mut disp = Vec::with_capacity(n * 2);
        for j in 0..n {
            let q = (rgb[c].v[j] as f64 * 4096.0).round().clamp(0.0, 65535.0) as u16;
            lin.extend_from_slice(&q.to_le_bytes());
            let d = (nbcomet::stretch_value(disp_rgb[c].v[j], white, soft) * 65535.0).round() as u16;
            disp.extend_from_slice(&d.to_le_bytes());
        }
        let lp = format!("{}.{}", out_prefix, lin_names[c]);
        std::fs::write(&lp, &lin).map_err(|e| format!("写 lin16 失败: {}", e))?;
        result.set(lin_names[c], &lp);
        let dp = format!("{}.{}", out_prefix, disp_names[c]);
        std::fs::write(&dp, &disp).map_err(|e| format!("写 disp16 失败: {}", e))?;
        result.set(disp_names[c], &dp);
        if export_float {
            let fp = format!("{}.{}", out_prefix, float_names[c]);
            let mut bytes = Vec::with_capacity(n * 4);
            for &v in &rgb[c].v {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            std::fs::write(&fp, &bytes).map_err(|e| format!("写 float 平面失败: {}", e))?;
            result.set(float_names[c], &fp);
        }
    }
    Ok(())
}

fn group_frames_of(spec: &Spec, group: &str) -> Vec<(String, String)> {
    spec.group_frames.iter()
        .filter(|(g, _, _)| g == group)
        .map(|(_, k, p)| (k.clone(), p.clone()))
        .collect()
}

/// job=sho: 多组窄带帧分别堆栈 → 通道配准 → (可选连续谱相减) →
/// palette 通道映射合成。spec:
///   frame_h=/frame_o= 必需, frame_s= (SHO) / frame_c= (连续谱) 可选
///   sho_palette=sho|hoo|hso (缺省: 有 S 组 sho, 否则 hoo)
///   sho_plane_s/h/o/c=r|g|b|lum (缺省 r/r/g/lum)
///   sho_gain_s/h/o, sho_auto_gain=1, sho_register=1,
///   sho_register_max=64, sho_continuum_k=0, sho_remove_gradient=0
/// 限制 (MVP 明说): 无宽带星层回填, 星色由 palette/增益决定,
/// 不是真实星色; 连续谱相减会一并减星。校准帧 calib_* 对所有
/// 组共用同一套 (逐组校准未做)。
fn job_sho(spec: &Spec, result: &mut JobResult, prog: JobProg) -> Result<(), String> {
    let out_prefix = spec.get("out_prefix").ok_or("缺 out_prefix")?.to_string();
    let groups: [(&str, &str, &str); 4] = [
        ("s", "SII", "r"),
        ("h", "Ha", "r"),
        ("o", "OIII", "g"),
        ("c", "连续谱", "lum"),
    ];
    let has_s = !group_frames_of(spec, "s").is_empty();
    let palette = spec.get("sho_palette")
        .map(|v| v.to_lowercase())
        .unwrap_or_else(|| if has_s { "sho".into() } else { "hoo".into() });
    let remove_gradient = spec.get_bool("sho_remove_gradient", false);
    let mut masters: [Option<Plane>; 4] = [None, None, None, None];
    let (mut valid_sum, mut skipped_sum) = (0i64, 0i64);
    let mut summary = String::new();
    for (i, (g, label, plane_def)) in groups.iter().enumerate() {
        let frames = group_frames_of(spec, g);
        if frames.is_empty() {
            if *g == "h" || *g == "o" {
                return Err(format!("窄带合成缺 {} 组帧 (frame_{}=...)", label, g));
            }
            continue;
        }
        let sub_prefix = format!("{}_grp{}", out_prefix, g);
        let r = run_sub_stack(spec, frames, &sub_prefix, remove_gradient, None, label, prog)?;
        valid_sum += result_get(&r, "valid").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        skipped_sum += result_get(&r, "skipped").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        let sel = spec.get(&format!("sho_plane_{}", g)).unwrap_or(plane_def);
        masters[i] = Some(master_plane(&r, sel)?);
        summary.push_str(&format!("{} 组: {} 帧堆栈完成 (取 {} 平面)\n",
            label, group_frames_of(spec, g).len(), sel));
    }
    let h_master = masters[1].take().ok_or("Ha 主图缺失")?;
    // 通道间平移配准到 Ha (S/O/连续谱)。
    let do_register = spec.get_bool("sho_register", true);
    let reg_max = spec.get_f32("sho_register_max", 64.0);
    for (i, (_, label, _)) in groups.iter().enumerate() {
        if i == 1 {
            continue;
        }
        if let Some(m) = &masters[i] {
            if m.w != h_master.w || m.h != h_master.h {
                return Err(format!("{} 主图尺寸 {}x{} 与 Ha {}x{} 不一致, 无法合成 (请统一裁切/画布)",
                    label, m.w, m.h, h_master.w, h_master.h));
            }
            if do_register {
                let est = nbcomet::register_translation(&h_master, m, reg_max)?;
                let gname = groups[i].0;
                result.set(&format!("sho_shift_{}", gname),
                    &format!("{:.2},{:.2},{:.3}", est.dx, est.dy, est.corr));
                if est.corr >= 0.25 {
                    let (med, _) = nbcomet::bg_stats(m);
                    masters[i] = Some(nbcomet::shift_plane(m, est.dx, est.dy, med));
                    summary.push_str(&format!("{} 配准到 Ha: 平移 ({:.2},{:.2})px, 相关 {:.3}\n",
                        label, est.dx, est.dy, est.corr));
                } else {
                    summary.push_str(&format!(
                        "{} 配准相关仅 {:.3} (<0.25), 未平移 — 请检查组间指向/星点是否足够\n",
                        label, est.corr));
                }
            }
        }
    }
    let par = nbcomet::ShoParams {
        palette: palette.clone(),
        gains: [
            spec.get_f32("sho_gain_s", 1.0),
            spec.get_f32("sho_gain_h", 1.0),
            spec.get_f32("sho_gain_o", 1.0),
        ],
        auto_gain: spec.get_bool("sho_auto_gain", true),
        continuum_k: spec.get_f32("sho_continuum_k", 0.0),
    };
    let out = nbcomet::sho_compose(
        masters[0].as_ref(), &h_master, masters[2].as_ref().ok_or("OIII 主图缺失")?,
        masters[3].as_ref(), &par,
    )?;
    result.set("sho_palette", &palette);
    for (i, g) in ["s", "h", "o"].iter().enumerate() {
        result.set(&format!("sho_bg_{}", g), &format!("{:.6}", out.bg[i]));
        result.set(&format!("sho_sigma_{}", g), &format!("{:.6}", out.sigma[i]));
        result.set(&format!("sho_gain_applied_{}", g), &format!("{:.4}", out.applied_gain[i]));
    }
    summary.push_str(&format!(
        "窄带合成 palette={} (R/G/B 来源通道), 自动归一={}, 连续谱相减 k={}\n",
        palette, par.auto_gain, par.continuum_k));
    summary.push_str(
        "限制: 无宽带星层回填, 星色由 palette 与增益决定而非真实星色; \
         连续谱相减会一并减掉星点。真实星色需另拍宽带 RGB 星层 (未含)。\n");
    result.set_i64("valid", valid_sum);
    result.set_i64("skipped", skipped_sum);
    write_compose_outputs(result, &out.rgb, &out_prefix, spec.get_bool("export_float", false))?;
    result.set("summary_b64", &b64_encode(summary.as_bytes()));
    Ok(())
}

/// 单帧亮度平面 (彗核自动定位用): 返回 (平面, 到全分辨率的缩放比)。
/// fits/argb/f16 直读; dng/raw 走既有渲染 (长边封顶 2048)。
fn frame_luminance(spec: &Spec, kind: &str, path: &str) -> Result<(Plane, f32), String> {
    let argb_to_lum = |img: &pano::Image| -> Plane {
        let v: Vec<f32> = img.px.iter().map(|&px| {
            let r = ((px >> 16) & 0xFF) as f32;
            let g = ((px >> 8) & 0xFF) as f32;
            let b = (px & 0xFF) as f32;
            (0.299 * r + 0.587 * g + 0.114 * b) / 255.0
        }).collect();
        Plane { w: img.w, h: img.h, v }
    };
    match kind {
        "fits" => {
            let mut st = crate::fits::FitsStream::open(Path::new(path))?;
            let (w, h) = (st.width as i32, st.height as i32);
            let n = (w * h) as usize;
            let (mut r, mut g, mut b, mut m) =
                (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0u8; n]);
            st.read_band_planes(0, st.height, &mut r, &mut g, &mut b, &mut m)?;
            let v: Vec<f32> = (0..n).map(|j| {
                if m[j] == 1 { 0.299 * r[j] + 0.587 * g[j] + 0.114 * b[j] } else { 0.0 }
            }).collect();
            Ok((Plane::new(w, h, v)?, 1.0))
        }
        "tiff" => {
            let mut st = crate::tiff::TiffStream::open_with_domain(
                Path::new(path), tiff_domain_spec(spec)?)?;
            let (w, h) = (st.width as i32, st.height as i32);
            let n = (w * h) as usize;
            let (mut r, mut g, mut b, mut m) =
                (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0u8; n]);
            st.read_band_planes(0, st.height, &mut r, &mut g, &mut b, &mut m)?;
            let v: Vec<f32> = (0..n).map(|j| {
                if m[j] == 1 { 0.299 * r[j] + 0.587 * g[j] + 0.114 * b[j] } else { 0.0 }
            }).collect();
            Ok((Plane::new(w, h, v)?, 1.0))
        }
        // 批11: 混合组帧种类 argb@宽x高[@方向] 与 stack 同口径,
        // 此前彗核定位报不支持帧种类、reason 只剩 comet_failed。
        k if k == "argb" || k.starts_with("argb@") => {
            let (w, h) = match parse_frame_kind(kind, path) {
                Ok(FrameKind::Argb(_, Some(dims), _)) => dims,
                _ => (spec.get_i32("width", 0), spec.get_i32("height", 0)),
            };
            let n = checked_image_pixels(w, h)?;
            let px = read_i32_plane_file(path, n)?;
            Ok((argb_to_lum(&pano::Image { w, h, px }), 1.0))
        }
        "f16" => {
            let (w, h) = (spec.get_i32("width", 0), spec.get_i32("height", 0));
            let n = checked_image_pixels(w, h)?;
            let data = std::fs::read(path).map_err(|e| e.to_string())?;
            if data.len() != n * 6 {
                return Err("f16 帧长度与 width/height 不符".into());
            }
            let v: Vec<f32> = (0..n).map(|j| {
                let o = j * 6;
                let ch = |k: usize| crate::half::to_float(
                    ((data[o + k] as u16) << 8) | data[o + k + 1] as u16);
                0.299 * ch(0) + 0.587 * ch(2) + 0.114 * ch(4)
            }).collect();
            Ok((Plane::new(w, h, v)?, 1.0))
        }
        "dng" => {
            let data = std::fs::read(path).map_err(|e| e.to_string())?;
            let p = dng::probe(&data);
            let img = render_dng_argb(Path::new(path), 2048)?;
            let scale = if img.w > 0 { p.display_width as f32 / img.w as f32 } else { 1.0 };
            Ok((argb_to_lum(&img), scale))
        }
        "raw" => {
            #[cfg(feature = "camraw")]
            {
                let meta = crate::camraw::probe(Path::new(path))?;
                let p = crate::camraw::meta_to_probe(&meta)?;
                let img = render_raw_argb(Path::new(path), 2048)?;
                let scale = if img.w > 0 { p.display_width as f32 / img.w as f32 } else { 1.0 };
                Ok((argb_to_lum(&img), scale))
            }
            #[cfg(not(feature = "camraw"))]
            {
                Err("此构建未启用相机 RAW 直读, 彗核自动定位不可用; 请换一组照片重试".into())
            }
        }
        other => Err(format!("彗核自动定位不支持帧种类 {}", other)),
    }
}

fn parse_xy(s: &str) -> Option<(f32, f32)> {
    let (a, b) = s.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// job=comet: 星空对齐栈 + 彗星对齐栈双栈, 蒙版内替换合成。
/// spec: frame=... 单组; comet_first=x,y comet_last=x,y (全分辨率
/// 像素, 参考帧坐标近似) 或 comet_auto=1 [comet_hint=x,y,r];
/// comet_ref=first|mid|last (缺省 mid), comet_radius (px, 缺省
/// 短边 5%), comet_feather (缺省半径 60%), comet_adaptive=1 (缺省开, 亮度门压蒙版内星轨)。
/// 彗核位置按帧序线性插值 (匀速假设); 彗星栈 = 星空变换复合
/// 逐帧预平移后同一 σ 裁剪累积, 星点在彗星栈内被裁剪/拖尾,
/// 蒙版外用星空栈。合成用替换不用相加 (相加过曝, 原型实测)。
fn job_comet(spec: &Spec, result: &mut JobResult, prog: JobProg) -> Result<(), String> {
    let out_prefix = spec.get("out_prefix").ok_or("缺 out_prefix")?.to_string();
    let frames = spec.frames.clone();
    let n = frames.len();
    result.set("comet_requested", "1");
    result.set("comet_effective", "0");
    if n < 3 {
        result.set("comet_reason", "insufficient_frames");
        return Err("彗星双栈至少需要 3 帧".into());
    }
    let mut summary = String::new();
    // 彗核首末位置: 手动优先, 否则自动定位 (DoG 弥散峰)。
    let (first, last) = if let (Some(f), Some(l)) = (spec.get("comet_first"), spec.get("comet_last")) {
        match (parse_xy(f), parse_xy(l)) {
            (Some(a), Some(b)) => (a, b),
            _ => {
                result.set("comet_reason", "bad_hint");
                return Err("comet_first/comet_last 格式应为 x,y".into());
            }
        }
    } else if spec.get_bool("comet_auto", false) {
        let hint = spec.get("comet_hint").and_then(|s| {
            let p: Vec<f32> = s.split(',').filter_map(|t| t.trim().parse().ok()).collect();
            if p.len() == 3 { Some((p[0], p[1], p[2])) } else { None }
        });
        let locate = |idx: usize, label: &str| -> Result<(f32, f32), String> {
            let (kind, path) = &frames[idx];
            let (lum, scale) = frame_luminance(spec, kind, path)?;
            let hint_small = hint.map(|(x, y, r)| (x / scale, y / scale, r / scale));
            let (x, y, conf) = nbcomet::locate_comet(&lum, hint_small);
            if conf < 6.0 {
                return Err(format!(
                    "彗核自动定位置信度过低 ({}帧 conf={:.1} < 6), 请换一组照片重试",
                    label, conf));
            }
            Ok((x * scale, y * scale))
        };
        // 首选首末帧差分定位 (星点偶极子弱于彗发); 差分不可靠
        // (彗星太慢/帧间漂移过大) 时回退单帧 DoG, 仍不过门报错。
        let pair = (|| -> Option<((f32, f32), (f32, f32), f32)> {
            let (lum_f, scale_f) = frame_luminance(spec, &frames[0].0, &frames[0].1).ok()?;
            let (lum_l, scale_l) = frame_luminance(spec, &frames[n - 1].0, &frames[n - 1].1).ok()?;
            if (scale_f - scale_l).abs() > 0.01 {
                return None;
            }
            let hint_small = hint.map(|(x, y, r)| (x / scale_f, y / scale_f, r / scale_f));
            let (f, l, conf) = nbcomet::locate_comet_pair(&lum_f, &lum_l, hint_small)?;
            if conf < 6.0 {
                return None;
            }
            Some(((f.0 * scale_f, f.1 * scale_f), (l.0 * scale_f, l.1 * scale_f), conf))
        })();
        if let Some((f, l, conf)) = pair {
            summary.push_str(&format!(
                "彗核自动定位 (首末帧差分, conf={:.1}): 首帧 ({:.1},{:.1}) 末帧 ({:.1},{:.1})\n",
                conf, f.0, f.1, l.0, l.1));
            (f, l)
        } else {
            let f = locate(0, "首")?;
            let l = locate(n - 1, "末")?;
            summary.push_str(&format!("彗核自动定位 (单帧 DoG): 首帧 ({:.1},{:.1}) 末帧 ({:.1},{:.1})\n",
                f.0, f.1, l.0, l.1));
            (f, l)
        }
    } else {
        result.set("comet_reason", "locate_failed");
        return Err("彗星双栈自动定位失败, 请换一组照片重试".into());
    };
    let ref_frac = match spec.get("comet_ref").unwrap_or("mid") {
        "first" => 0.0,
        "last" => 1.0,
        _ => 0.5,
    };
    let pos = |t: f32| (first.0 + (last.0 - first.0) * t, first.1 + (last.1 - first.1) * t);
    let center = pos(ref_frac);
    let vel = ((last.0 - first.0) / (n - 1) as f32, (last.1 - first.1) / (n - 1) as f32);
    let offsets: Vec<String> = (0..n).map(|i| {
        let p = pos(i as f32 / (n - 1) as f32);
        format!("{:.3},{:.3}", p.0 - center.0, p.1 - center.1)
    }).collect();
    let remove_gradient = spec.get_bool("comet_remove_gradient", false);
    let star_r = run_sub_stack(spec, frames.clone(), &format!("{}_star", out_prefix),
        remove_gradient, None, "星空栈", prog)?;
    let comet_r = run_sub_stack(spec, frames, &format!("{}_comet", out_prefix),
        remove_gradient, Some(&offsets.join(";")), "彗星栈", prog)?;
    let star = master_rgb(&star_r)?;
    let comet = master_rgb(&comet_r)?;
    let (w, h) = (star[0].w, star[0].h);
    let radius = spec.get_f32("comet_radius", 0.0);
    let radius = if radius > 0.0 { radius } else { (0.05 * w.min(h) as f32).clamp(24.0, 400.0) };
    let feather = spec.get_f32("comet_feather", radius * 0.6);
    let adaptive = spec.get_bool("comet_adaptive", true);
    let combined = nbcomet::comet_combine(&star, &comet, center.0, center.1, radius, feather, adaptive)?;
    // 量化: 彗核峰值 (中心半径/2 内亮度峰) 三栈对照。
    let peak = |rgb: &[Plane; 3]| -> f32 {
        let mut best = f32::MIN;
        let r = (radius * 0.5).max(4.0);
        for y in ((center.1 - r) as i32).max(0)..=((center.1 + r) as i32).min(h - 1) {
            for x in ((center.0 - r) as i32).max(0)..=((center.0 + r) as i32).min(w - 1) {
                let j = (y * w + x) as usize;
                let lum = 0.299 * rgb[0].v[j] + 0.587 * rgb[1].v[j] + 0.114 * rgb[2].v[j];
                if lum > best {
                    best = lum;
                }
            }
        }
        best
    };
    result.set("comet_effective", "1");
    result.set("comet_reason", "");
    result.set("comet_center", &format!("{:.2},{:.2}", center.0, center.1));
    result.set("comet_velocity", &format!("{:.3},{:.3}", vel.0, vel.1));
    result.set("comet_peak_star", &format!("{:.6}", peak(&star)));
    result.set("comet_peak_comet", &format!("{:.6}", peak(&comet)));
    result.set("comet_peak_combined", &format!("{:.6}", peak(&combined)));
    result.set_i64("valid",
        result_get(&star_r, "valid").and_then(|v| v.parse().ok()).unwrap_or(0));
    result.set_i64("skipped",
        result_get(&star_r, "skipped").and_then(|v| v.parse().ok()).unwrap_or(0));
    summary.push_str(&format!(
        "彗星双栈: {} 帧, 彗核速度 ({:.2},{:.2})px/帧, 参考历元中心 ({:.1},{:.1}), \
         蒙版半径 {:.0}px 羽化 {:.0}px{}, 蒙版内替换合成 (非相加)\n",
        n, vel.0, vel.1, center.0, center.1, radius, feather,
        if adaptive { " + 亮度门" } else { "" }));
    summary.push_str(&format!(
        "彗核峰值亮度: 星空栈 {:.4} / 彗星栈 {:.4} / 合成 {:.4}\n",
        peak(&star), peak(&comet), peak(&combined)));
    summary.push_str(
        "限制: 彗核匀速线性插值; 手动坐标为参考帧坐标近似 (帧间星空漂移由对齐变换吸收, \
         标记坐标本身的漂移未校正); 大彗尾超出蒙版部分取星空栈 (会被 σ 裁剪削弱), \
         请按彗尾范围调大 comet_radius。\n");
    write_compose_outputs(result, &combined, &out_prefix, spec.get_bool("export_float", false))?;
    result.set("summary_b64", &b64_encode(summary.as_bytes()));
    Ok(())
}

/// 按补丁改写成品文件: `off` 列出的轨迹写 "去除" 值, 其余写 "保留" 值。
/// 可反复调用, 随时勾回。
fn job_trails(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    use std::io::{Seek, SeekFrom, Write};
    let patch = std::fs::read(spec.get("patch").ok_or("缺 patch")?).map_err(|e| e.to_string())?;
    let off: std::collections::HashSet<u32> = spec
        .get("off")
        .unwrap_or("")
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = patch.get(at..at + n).ok_or("轨迹补丁不完整")?;
        at += n;
        Ok(s)
    };
    let u32le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let magic = take(8)?;
    let v2 = if magic == b"SFTR2\0\0\0" { true }
        else if magic == b"SFTR1\0\0\0" { false }
        else { return Err("轨迹补丁格式不支持".into()); };
    let w = u32le(take(4)?) as u64;
    let h = u32le(take(4)?) as u64;
    let count = u32le(take(4)?);
    let has16 = u32le(take(4)?) != 0;
    let open = |key: &str, elem: u64| -> Result<std::fs::File, String> {
        let path = spec.get(key).ok_or_else(|| format!("缺 {}", key))?;
        let f = std::fs::OpenOptions::new().write(true).open(path).map_err(|e| e.to_string())?;
        if f.metadata().map_err(|e| e.to_string())?.len() < w * h * elem {
            return Err(format!("{} 尺寸与补丁不符", key));
        }
        Ok(f)
    };
    let mut argb = open("argb", 4)?;
    let mut planes = Vec::new();
    if has16 {
        for key in ["lin16r", "lin16g", "lin16b", "disp16r", "disp16g", "disp16b"] {
            planes.push(open(key, 2)?);
        }
    }
    let rec = if has16 { 36 } else { 12 };
    let mut trails = Vec::new();
    for _ in 0..count {
        if v2 { take(28)?; } // frame/p0/p1/head_ratio/head 元数据
        let n = u32le(take(4)?) as usize;
        trails.push(take(n.checked_mul(rec).ok_or("轨迹补丁长度溢出")?)?);
    }
    // 先写所有保留项, 再写去除项: 交叉处以去除为准
    for removed in [false, true] {
        for (k, data) in trails.iter().enumerate() {
            if off.contains(&(k as u32)) != removed {
                continue;
            }
            let side = removed as usize;
            for px in data.chunks_exact(rec) {
                let i = u32le(&px[0..4]) as u64;
                if i >= w * h {
                    return Err("轨迹补丁像素越界".into());
                }
                let o = 4 + side * 4;
                argb.seek(SeekFrom::Start(i * 4)).map_err(|e| e.to_string())?;
                argb.write_all(&px[o..o + 4]).map_err(|e| e.to_string())?;
                for (g, f) in planes.iter_mut().enumerate() {
                    // 布局: lin 保留3 去除3, disp 保留3 去除3
                    let o = 12 + ((g / 3) * 6 + side * 3 + g % 3) * 2;
                    f.seek(SeekFrom::Start(i * 2)).map_err(|e| e.to_string())?;
                    f.write_all(&px[o..o + 2]).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    result.set("ok", "1");
    Ok(())
}

fn copy_plane_i(st: &mut crate::store::BandStore, plane: i32, w: i32, h: i32, path: &Path) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut buf = vec![0i32; (rows * w) as usize];
        st.read_band_i(plane, y0, &mut buf, rows)?;
        let mut bytes = Vec::with_capacity(buf.len() * 4);
        for v in &buf {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn copy_plane_h(st: &mut crate::store::BandStore, plane: i32, w: i32, h: i32, path: &Path) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut buf = vec![0u16; (rows * w) as usize];
        st.read_band_h(plane, y0, &mut buf, rows)?;
        let mut bytes = Vec::with_capacity(buf.len() * 2);
        for v in &buf {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn copy_plane_f(st: &mut crate::store::BandStore, plane: i32, w: i32, h: i32, path: &Path) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut buf = vec![0f32; (rows * w) as usize];
        st.read_band_f(plane, y0, &mut buf, rows)?;
        let mut bytes = Vec::with_capacity(buf.len() * 4);
        for v in &buf {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn copy_plane_b(st: &mut crate::store::BandStore, plane: i32, w: i32, h: i32, path: &Path) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    const BAND: i32 = 256;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let mut buf = vec![0u8; (rows * w) as usize];
        st.read_band_b(plane, y0, &mut buf, rows)?;
        f.write_all(&buf).map_err(|e| e.to_string())?;
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(())
}

// 大图导出按小块编码，避免先创建与整张图等大的临时 Vec。
// 16K 个像素对应 64 KiB 缓冲区，输出字节序与旧实现完全一致。
#[cfg(test)]
mod dng_cache_cleanup_guard_tests {
    use super::*;

    #[test]
    fn cache_guard_removes_completed_and_partial_files_on_scope_exit() {
        let dir = std::env::temp_dir().join(format!(
            "starstack-cache-guard-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let tag = "guard_test";
        let complete = dir.join(format!("sfbayer_{}_0.u16", tag));
        let partial = dir.join(format!("sfbayer_{}_0.part", tag));
        std::fs::write(&complete, [1u8, 2]).unwrap();
        std::fs::write(&partial, [3u8, 4]).unwrap();
        {
            let _guard = DngCacheCleanup { dir: dir.clone(), tag: tag.to_string(), frames: 1 };
        }
        assert!(!complete.exists());
        assert!(!partial.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}


#[cfg(test)]
mod v37_mask_model_boundary_tests {
    use super::*;

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "starstack-mask-{}-{}-{}.sfm",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn model_round_trip_and_truncation_validation() {
        let model = Model {
            horizon: vec![3.0; 8],
            all_sky: false,
            w: 8,
            h: 8,
            median_horizon: 3.0,
            cell_mask: Some(vec![0.0, 0.25, 0.5, 0.75]),
            cell: 4,
            gw: 2,
            gh: 2,
            boundary_fill: false,
        };
        let path = temp_path("roundtrip");
        write_model(&path, &model).unwrap();
        let loaded = read_model(&path).unwrap();
        assert_eq!(loaded.w, model.w);
        assert_eq!(loaded.h, model.h);
        assert_eq!(loaded.horizon, model.horizon);
        assert_eq!(loaded.cell_mask, model.cell_mask);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(read_model(&path).is_err());
        let mut trailing = bytes;
        trailing.push(0);
        std::fs::write(&path, trailing).unwrap();
        assert!(read_model(&path).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn mask_dimensions_reject_zero_and_overflow() {
        assert!(checked_image_pixels(0, 10).is_err());
        assert!(checked_image_pixels(10, -1).is_err());
        assert!(checked_image_pixels(i32::MAX, 2).is_err());
    }

    #[test]
    fn plane_file_readers_validate_lengths_and_finite_values() {
        let f32_path = temp_path("f32");
        let mut f32_bytes = Vec::new();
        f32_bytes.extend_from_slice(&1.25f32.to_le_bytes());
        f32_bytes.extend_from_slice(&(-2.0f32).to_le_bytes());
        std::fs::write(&f32_path, f32_bytes).unwrap();
        assert_eq!(read_f32_plane_file(f32_path.to_str().unwrap(), 2).unwrap(), vec![1.25, -2.0]);
        assert!(read_f32_plane_file(f32_path.to_str().unwrap(), 1).is_err());
        std::fs::write(&f32_path, f32::NAN.to_le_bytes()).unwrap();
        assert!(read_f32_plane_file(f32_path.to_str().unwrap(), 1).is_err());
        let _ = std::fs::remove_file(f32_path);

        let i32_path = temp_path("i32");
        let mut i32_bytes = Vec::new();
        i32_bytes.extend_from_slice(&7i32.to_le_bytes());
        i32_bytes.extend_from_slice(&(-9i32).to_le_bytes());
        std::fs::write(&i32_path, i32_bytes).unwrap();
        assert_eq!(read_i32_plane_file(i32_path.to_str().unwrap(), 2).unwrap(), vec![7, -9]);
        assert!(read_i32_plane_file(i32_path.to_str().unwrap(), 1).is_err());
        let _ = std::fs::remove_file(i32_path);
    }

    #[test]
    fn calib_peak_estimate_scales_with_masters() {
        // 50MP (8280×6208): 偏置+平场两份 f32 主帧并存约 1.2 GB
        let both = calib_peak_estimate(8280, 6208, true, true, true, false);
        assert!(both > 1_200_000_000 && both < 1_350_000_000, "both={both}");
        // 只平场: 一份主帧, 约减半
        let flat_only = calib_peak_estimate(8280, 6208, false, false, true, false);
        assert!(flat_only < both / 2 + 64 * 1024 * 1024, "flat={flat_only}");
        // 只坏点检测: 12 B/px
        let defects = calib_peak_estimate(8280, 6208, true, false, false, false);
        assert_eq!(defects, 8280u64 * 6208 * 12);
        // 手机 12.6MP 全开远低于 512 MiB 下限预算
        assert!(calib_peak_estimate(4096, 3072, true, true, true, false) < 512 * 1024 * 1024);
        assert_eq!(calib_peak_estimate(0, 0, true, true, true, false), 64 * 1024 * 1024);
    }

    #[test]
    fn model_rejects_invalid_grid_and_non_finite_values() {
        let model = Model {
            horizon: vec![3.0; 8],
            all_sky: false,
            w: 8,
            h: 8,
            median_horizon: 3.0,
            cell_mask: Some(vec![0.0, 0.25, 0.5, 0.75]),
            cell: 4,
            gw: 2,
            gh: 2,
            boundary_fill: false,
        };
        let path = temp_path("invalid");
        write_model(&path, &model).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // 网格宽度字段位于固定头部偏移 21。
        bytes[21..25].copy_from_slice(&3i32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_model(&path).is_err());
        write_model(&path, &model).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // 固定头部为 30 字节，首个 horizon f32 从偏移 30 开始。
        bytes[30..34].copy_from_slice(&f32::NAN.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_model(&path).is_err());
        let _ = std::fs::remove_file(path);
    }
}

// ---------- SPCC (opt-in, 默认关; job=spcc 才进入, stack 通路零触碰) ----------
//
// spec: width/height, lin_prefix (读 <prefix>.lin16r/g/b, u16 LE 线性平面),
//   spcc_catalog=星表包路径 (缺省/解算失败 -> 近似回退并明确标注),
//   spcc_hint_ra/spcc_hint_dec (度), spcc_radius (度, 默认 4.5),
//   spcc_g_max (测光星等上限, 默认 13),
//   spcc_apply=1 + out_prefix -> 写增益应用后的 lin16 三平面。
// result: spcc_label / spcc_solved / spcc_gain_r|g|b / spcc_n_stars /
//   wcs_ra|dec|arcsec_px|rot_deg|parity|inliers|resid_med_px。
fn job_spcc(spec: &Spec, result: &mut JobResult) -> Result<(), String> {
    let w = spec.get_i32("width", 0);
    let h = spec.get_i32("height", 0);
    if w <= 0 || h <= 0 {
        return Err("spcc 缺 width/height".into());
    }
    let prefix = spec.get("lin_prefix").ok_or("spcc 缺 lin_prefix")?;
    let n = (w as usize) * (h as usize);
    let mut planes: Vec<Vec<f32>> = Vec::new();
    for c in ["r", "g", "b"] {
        let path = format!("{}.lin16{}", prefix, c);
        let data = std::fs::read(&path).map_err(|e| format!("读 {} 失败: {}", path, e))?;
        if data.len() < n * 2 {
            return Err(format!("{} 长度不足", path));
        }
        planes.push(
            data[..n * 2]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]) as f32)
                .collect(),
        );
    }
    let refs: [&[f32]; 3] = [&planes[0], &planes[1], &planes[2]];
    // 检测星 (亮度平面), 按 peak 降序
    let lum: Vec<f32> = (0..n).map(|i| planes[0][i] + planes[1][i] + planes[2][i]).collect();
    let det_res = detect(&lum, w, h, DEFAULT_THRESHOLD_COEFF);
    let mut stars = det_res.stars;
    stars.sort_by(|a, b| b.peak.partial_cmp(&a.peak).unwrap_or(std::cmp::Ordering::Equal));
    let det: Vec<(f64, f64)> = stars.iter().map(|s| (s.x as f64, s.y as f64)).collect();
    result.set_i64("spcc_detected", det.len() as i64);

    let mut solved = false;
    let mut calib: Option<crate::spcc::SpccResult> = None;
    if let Some(cat_path) = spec.get("spcc_catalog") {
        let hint_ra = spec.get_f32("spcc_hint_ra", f32::NAN) as f64;
        let hint_dec = spec.get_f32("spcc_hint_dec", f32::NAN) as f64;
        if hint_ra.is_finite() && hint_dec.is_finite() {
            let data = std::fs::read(cat_path)
                .map_err(|e| format!("读星表包 {} 失败: {}", cat_path, e))?;
            let radius = spec.get_f32("spcc_radius", 4.5) as f64;
            let (cone, release, crc) =
                crate::spcc::cone_from_pack(&data, hint_ra, hint_dec, radius, 25000)?;
            result.set_i64("spcc_cone_stars", cone.len() as i64);
            result.set_i64("spcc_pack_release", release as i64);
            result.set("spcc_pack_crc32", &crc.map(|c| format!("{:08x}", c)).unwrap_or_default());
            if let Some(wcs) = crate::spcc::solve_hinted(&det, &cone, hint_ra, hint_dec, w, h) {
                solved = true;
                result.set("wcs_ra", &format!("{:.6}", wcs.ra));
                result.set("wcs_dec", &format!("{:.6}", wcs.dec));
                result.set("wcs_arcsec_px", &format!("{:.4}", wcs.arcsec_px));
                result.set("wcs_rot_deg", &format!("{:.3}", wcs.rot_deg));
                result.set_i64("wcs_parity", wcs.parity as i64);
                result.set_i64("wcs_inliers", wcs.inliers as i64);
                result.set("wcs_resid_med_px", &format!("{:.3}", wcs.resid_med_px));
                let g_max = spec.get_f32("spcc_g_max", 13.0);
                calib = crate::spcc::calibrate(&refs, w, h, &wcs, &cone, 65535.0, g_max);
            }
        }
    }
    if calib.is_none() {
        // 无解回退: 近似星色中性化, 标签明确标注非 SPCC
        calib = crate::spcc::approx_starcolor(&refs, w, h, &det, 65535.0);
    }
    let calib = calib.ok_or("SPCC 标定失败: 检测星不足")?;
    result.set("spcc_label", calib.label);
    // WCS 解出但测光回归不足转近似时 solved 必须为 0, 不冒充已校准。
    let _ = solved;
    result.set_i64("spcc_solved", if calib.label == "gaia-bprp-regression" { 1 } else { 0 });
    result.set("spcc_gain_r", &format!("{:.5}", calib.gains[0]));
    result.set("spcc_gain_g", &format!("{:.5}", calib.gains[1]));
    result.set("spcc_gain_b", &format!("{:.5}", calib.gains[2]));
    result.set_i64("spcc_n_stars", calib.n_stars as i64);
    result.set("spcc_sigma_r", &format!("{:.4}", calib.sigma_r));
    result.set("spcc_sigma_b", &format!("{:.4}", calib.sigma_b));
    if spec.get_bool("spcc_apply", false) {
        let out_prefix = spec.get("out_prefix").ok_or("spcc_apply 缺 out_prefix")?;
        for (c, gain) in ["r", "g", "b"].iter().zip(calib.gains.iter()) {
            let plane = &planes[["r", "g", "b"].iter().position(|x| x == c).unwrap()];
            let mut buf = Vec::with_capacity(n * 2);
            for &v in plane {
                let o = (v as f64 * gain).round().clamp(0.0, 65535.0) as u16;
                buf.extend_from_slice(&o.to_le_bytes());
            }
            std::fs::write(format!("{}.lin16{}", out_prefix, c), buf)
                .map_err(|e| format!("写增益平面失败: {}", e))?;
        }
    }
    Ok(())
}
