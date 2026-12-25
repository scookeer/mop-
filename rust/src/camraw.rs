//! 相机 RAW 直读 (v67.4.25 合入): LibRaw (C++) 经薄 FFI 封装接入线性管线。
//!
//! 路线: LibRaw 保持 C++ (Android 独立 libsfraw.so, 主机静态链入), native/sfraw_shim.c 把 LibRaw
//! C API 收敛成扁平元数据结构; 本模块是唯一的 unsafe 边界, 对上层
//! 暴露与 DNG 相同的 dng::Probe 语义 + u16 Bayer 平面, 现有对齐/堆栈/
//! 星轨/流星管线不感知品牌。仅 --features camraw 时编译。
//!
//! 第一版范围: 只收 Bayer 单通道 CFA。X-Trans / Foveon / 4 通道
//! (像素偏移移、mRAW/sRAW、索尼无损中/小档等) 明确报错, 不静默
//! 降级成预览图。

use crate::dng;
use crate::linear::{checked_band_len, LRes, LinearSource};
use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;

// ---- FFI 镜像结构: 必须与 native/sfraw_shim.c 的 SfRawMeta 一致 ----
#[repr(C)]
#[derive(Clone, Copy)]
struct SfRawMeta {
    raw_width: i32,
    raw_height: i32,
    width: i32,
    height: i32,
    left_margin: i32,
    top_margin: i32,
    flip: i32,
    colors: i32,
    is_foveon: i32,
    xtrans: i32,
    filters: i32,
    color00: i32,
    color01: i32,
    color10: i32,
    color11: i32,
    raw_bps: i32,
    dng_version: i32,
    black: f64,
    cblack: [f64; 4],
    maximum: f64,
    data_maximum: f64,
    linear_max: [f64; 4],
    dng_black: f64,
    fuji_black: [f64; 4],
    cam_mul: [f64; 4],
    pre_mul: [f64; 4],
    cam_xyz: [[f64; 3]; 4],
    rgb_cam: [[f64; 4]; 3],
    cmatrix: [[f64; 4]; 3],
    make: [u8; 64],
    model: [u8; 64],
    cdesc: [u8; 8],
    unpack_name: [u8; 96],
    xtrans_pat: [u8; 37],
    border_black: [f64; 4],
    border_black_all: f64,
    border_count: i32,
}

impl SfRawMeta {
    fn zeroed() -> Self {
        // SAFETY: 全数值/字节数组结构, 全零是合法初值。
        unsafe { std::mem::zeroed() }
    }
}

extern "C" {
    fn sfraw_libraw_version() -> *const c_char;
    fn sfraw_probe(path: *const c_char, out: *mut SfRawMeta, err: *mut c_char, err_len: c_int) -> c_int;
    fn sfraw_decode(
        path: *const c_char,
        out: *mut SfRawMeta,
        bayer: *mut u16,
        bayer_cap: usize,
        kind: *mut i32,
        err: *mut c_char,
        err_len: c_int,
    ) -> c_int;
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// 解码库版本字符串 (验收报告用)。
pub fn libraw_version() -> String {
    // SAFETY: LibRaw 返回静态字符串。
    unsafe {
        let p = sfraw_libraw_version();
        if p.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// 安全侧元数据 (统一帧结构)。
#[derive(Clone, Debug)]
pub struct RawMeta {
    pub make: String,
    pub model: String,
    pub raw_width: i32,
    pub raw_height: i32,
    pub width: i32,
    pub height: i32,
    pub left_margin: i32,
    pub top_margin: i32,
    pub flip: i32,
    pub colors: i32,
    pub is_foveon: bool,
    pub xtrans: bool,
    pub xtrans_pat: String,
    pub cdesc: String,
    /// raw 坐标 (0,0) 起 2x2 通道号 (LibRaw COLOR: 0=R 1=G 2=B 3=G2)
    pub color2x2: [[i32; 2]; 2],
    pub raw_bps: i32,
    pub dng_version: i32,
    pub black: f64,
    pub cblack: [f64; 4],
    pub maximum: f64,
    pub data_maximum: f64,
    pub linear_max: [f64; 4],
    pub dng_black: f64,
    pub fuji_black: [f64; 4],
    pub cam_mul: [f64; 4],
    pub pre_mul: [f64; 4],
    pub cam_xyz: [[f64; 3]; 4],
    pub rgb_cam: [[f64; 4]; 3],
    pub cmatrix: [[f64; 4]; 3],
    pub unpack_name: String,
    /// 光学黑边框中位数 (按 raw 相位), 解码后才有; 0 = 无边框/未解码
    pub border_black: [f64; 4],
    pub border_black_all: f64,
    pub border_count: i32,
}

impl From<&SfRawMeta> for RawMeta {
    fn from(m: &SfRawMeta) -> Self {
        RawMeta {
            make: cstr(&m.make),
            model: cstr(&m.model),
            raw_width: m.raw_width,
            raw_height: m.raw_height,
            width: m.width,
            height: m.height,
            left_margin: m.left_margin,
            top_margin: m.top_margin,
            flip: m.flip,
            colors: m.colors,
            is_foveon: m.is_foveon != 0,
            xtrans: m.xtrans != 0,
            xtrans_pat: cstr(&m.xtrans_pat),
            cdesc: cstr(&m.cdesc),
            color2x2: [[m.color00, m.color01], [m.color10, m.color11]],
            raw_bps: m.raw_bps,
            dng_version: m.dng_version,
            black: m.black,
            cblack: m.cblack,
            maximum: m.maximum,
            data_maximum: m.data_maximum,
            linear_max: m.linear_max,
            dng_black: m.dng_black,
            fuji_black: m.fuji_black,
            cam_mul: m.cam_mul,
            pre_mul: m.pre_mul,
            cam_xyz: m.cam_xyz,
            rgb_cam: m.rgb_cam,
            cmatrix: m.cmatrix,
            unpack_name: cstr(&m.unpack_name),
            border_black: m.border_black,
            border_black_all: m.border_black_all,
            border_count: m.border_count,
        }
    }
}

fn call_probe(path: &std::path::Path) -> Result<RawMeta, String> {
    let cpath = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| format!("路径含 NUL 字节: {}", path.display()))?;
    let mut meta = SfRawMeta::zeroed();
    let mut err = [0u8; 256];
    // SAFETY: cpath/meta/err 在调用期间存活且尺寸与 shim 约定一致。
    let rc = unsafe {
        sfraw_probe(
            cpath.as_ptr(),
            &mut meta,
            err.as_mut_ptr() as *mut c_char,
            err.len() as c_int,
        )
    };
    if rc != 0 {
        return Err(format!("LibRaw 打开失败 ({}): {}", path.display(), cstr(&err)));
    }
    Ok(RawMeta::from(&meta))
}

/// 只读元数据 (open_file, 不解码像素)。
pub fn probe(path: &std::path::Path) -> Result<RawMeta, String> {
    call_probe(path)
}

/// 数据种类: 0=Bayer 单通道, 1=color4, 2=color3, 3=float,
/// 4=float3, 5=float4, -1=无。
pub fn kind_name(kind: i32) -> &'static str {
    match kind {
        0 => "bayer",
        1 => "color4",
        2 => "color3",
        3 => "float",
        4 => "float3",
        5 => "float4",
        _ => "none",
    }
}

/// 解码串行锁 (阻塞项二): 尼康 HE/HE* 单帧解码峰值约 508MB,
/// 若按管线并行预算多帧同时 unpack, 峰值按帧数叠加必爆内存。
/// camraw 解码全局串行, 管线其余阶段 (去马赛克/累积) 仍并行;
/// 代价是多帧解码排队, 换内存峰值只算一帧。
static DECODE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 整帧解码。kind=0 时返回可见区 Bayer 平面 (width*height);
/// 其它 kind 返回空平面, 由调用方明确拒绝。
pub fn decode(path: &std::path::Path) -> Result<(RawMeta, i32, Vec<u16>), String> {
    let _guard = DECODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pre = call_probe(path)?;
    let npix = (pre.width as i64).checked_mul(pre.height as i64).unwrap_or(0);
    if npix <= 0 || npix > 250_000_000 {
        return Err(format!(
            "相机 RAW 尺寸非法或超过安全上限: {}x{} ({})",
            pre.width,
            pre.height,
            path.display()
        ));
    }
    let mut bayer = vec![0u16; npix as usize];
    let cpath = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| format!("路径含 NUL 字节: {}", path.display()))?;
    let mut meta = SfRawMeta::zeroed();
    let mut kind: i32 = -1;
    let mut err = [0u8; 256];
    // SAFETY: 同 call_probe; bayer 容量为可见区像素数, shim 只在
    // kind=0 且容量足够时写入。
    let rc = unsafe {
        sfraw_decode(
            cpath.as_ptr(),
            &mut meta,
            bayer.as_mut_ptr(),
            bayer.len(),
            &mut kind,
            err.as_mut_ptr() as *mut c_char,
            err.len() as c_int,
        )
    };
    if rc != 0 {
        return Err(format!("LibRaw 解码失败 ({}): {}", path.display(), cstr(&err)));
    }
    if kind != 0 {
        bayer = Vec::new();
    }
    Ok((RawMeta::from(&meta), kind, bayer))
}

fn inv3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let (a, b, c) = (m[0][0], m[0][1], m[0][2]);
    let (d, e, f) = (m[1][0], m[1][1], m[1][2]);
    let (g, h, i) = (m[2][0], m[2][1], m[2][2]);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let s = 1.0 / det;
    Some([
        [(e * i - f * h) * s, (c * h - b * i) * s, (b * f - c * e) * s],
        [(f * g - d * i) * s, (a * i - c * g) * s, (c * d - a * f) * s],
        [(d * h - e * g) * s, (b * g - a * h) * s, (a * e - b * d) * s],
    ])
}

/// 机型表黑电平兜底 (边框估计不可用时, 如 probe 阶段)。
/// 只覆盖实测确认 snapshot 返回 0 的品牌: 富士 GFX 64 / X 系 1020,
/// Pentax 64。其余返回 0, 由上层按黑/白电平非法明确报错。
pub fn model_black_fallback(m: &RawMeta) -> f64 {
    let make = m.make.to_ascii_uppercase();
    if make.contains("FUJIFILM") || make.contains("FUJI") {
        if m.model.to_ascii_uppercase().starts_with("GFX") {
            64.0
        } else {
            1020.0
        }
    } else if make.contains("PENTAX") || make.contains("RICOH") {
        64.0
    } else {
        0.0
    }
}

/// 有效黑电平 (报告口径): 报告值 -> 边框中位数 -> 机型表。
/// raw-check 与验收用; X-Trans 被拒时也由此给出正确数值。
pub fn effective_black(m: &RawMeta) -> f64 {
    if m.black > 0.0 {
        m.black
    } else if m.border_black_all > 0.0 {
        m.border_black_all
    } else {
        model_black_fallback(m)
    }
}

/// 元数据 -> 现有管线 dng::Probe 语义。
/// 口径: color_matrix1 = cam_xyz (LibRaw 该矩阵实为 XYZ->相机,
/// 与 DNG ColorMatrix1 同向; 已用 Small Tree 转制 DNG 逐值核对);
/// neutral = [G/R, 1, G/B] (cam_mul 白平衡乘子的倒数比, 与转制 DNG 同口径);
/// black[y][x] = black + cblack[通道号]; white = maximum。
pub fn meta_to_probe(m: &RawMeta) -> Result<dng::Probe, String> {
    if m.xtrans {
        return Err(format!(
            "富士 X-Trans CFA 第一版不支持 ({} {}), 请先转 DNG/TIFF 或换 Bayer 机型",
            m.make, m.model
        ));
    }
    if m.is_foveon {
        return Err(format!("Foveon 传感器不支持 ({} {})", m.make, m.model));
    }
    if m.colors != 3 {
        return Err(format!(
            "相机 RAW 通道数 {} 非 3 ({} {}), 不支持",
            m.colors, m.make, m.model
        ));
    }
    if m.width <= 0 || m.height <= 0 {
        return Err(format!("相机 RAW 可见区尺寸非法: {}x{}", m.width, m.height));
    }
    let mut p = dng::Probe {
        supported: true,
        reason: None,
        width: m.width,
        height: m.height,
        orientation: match m.flip {
            3 => 3,
            5 => 8,
            6 => 6,
            _ => 1,
        },
        display_width: 0,
        display_height: 0,
        compression: 0,
        bits_per_sample: m.raw_bps,
        cfa_ch: [[0; 2]; 2],
        black: [[0.0; 2]; 2],
        white_level: 0.0,
        neutral: [1.0; 3],
        color_matrix1: [[0.0; 3]; 3],
        chunks: Vec::new(),
        ljpeg_nf: 0,
        ljpeg_prec: 0,
        little_endian: true,
        lens_note: String::new(),
        gain_maps: Default::default(),
    };
    let swap = p.orientation >= 5;
    p.display_width = if swap { m.height } else { m.width };
    p.display_height = if swap { m.width } else { m.height };
    // 可见区左上角在 raw 坐标的相位
    for y in 0..2 {
        for x in 0..2 {
            let ch = m.color2x2[(y + m.top_margin.rem_euclid(2) as usize) % 2]
                [(x + m.left_margin.rem_euclid(2) as usize) % 2];
            if !(0..=3).contains(&ch) {
                return Err(format!(
                    "非 Bayer CFA 数据 (通道号 {}, {} {}): 像素偏移移/mRAW/sRAW/小尺寸无损档等 4 通道格式第一版不支持",
                    ch, m.make, m.model
                ));
            }
            p.cfa_ch[y][x] = if ch == 3 { 1 } else { ch };
            // 黑电平兜底 (阻塞项一): LibRaw snapshot 对富士 RAF /
            // Pentax DNG 的 color.black 返回 0。顺序: 报告值 ->
            // fuji/dng levels -> 光学黑边框中位数 (解码后, 按相位) ->
            // 机型表 (probe 阶段无像素时)。报告值非零的样本不受影响。
            let parity = ((y + m.top_margin.rem_euclid(2) as usize) % 2) * 2
                + (x + m.left_margin.rem_euclid(2) as usize) % 2;
            let base = if m.black + m.cblack[ch as usize] > 0.0 {
                m.black + m.cblack[ch as usize]
            } else if m.fuji_black[ch as usize] > 0.0 {
                m.fuji_black[ch as usize]
            } else if m.dng_black > 0.0 {
                m.dng_black
            } else if m.border_black[parity] > 0.0 {
                m.border_black[parity]
            } else if m.border_black_all > 0.0 {
                m.border_black_all
            } else {
                model_black_fallback(m)
            };
            p.black[y][x] = base;
        }
    }
    let white = if m.maximum > 0.0 {
        m.maximum
    } else if m.linear_max.iter().any(|&v| v > 0.0) {
        m.linear_max.iter().cloned().fold(0.0f64, f64::max)
    } else {
        m.data_maximum
    };
    if white <= 0.0 || p.black.iter().flatten().any(|&b| b >= white) {
        return Err(format!(
            "相机 RAW 黑/白电平非法: black={:?} white={}",
            p.black, white
        ));
    }
    p.white_level = white;
    let mul = if m.cam_mul[0] > 0.0 && m.cam_mul[1] > 0.0 && m.cam_mul[2] > 0.0 {
        m.cam_mul
    } else {
        m.pre_mul
    };
    if mul[0] > 0.0 && mul[1] > 0.0 && mul[2] > 0.0 {
        p.neutral = [mul[1] / mul[0], 1.0, mul[1] / mul[2]];
    }
    let cam_xyz3 = [m.cam_xyz[0], m.cam_xyz[1], m.cam_xyz[2]];
    if inv3(&cam_xyz3).is_some() {
        p.color_matrix1 = cam_xyz3;
    } else {
        // 无色彩矩阵时退化为单位阵 (色彩不准但不崩), 验收报告需标注
        p.color_matrix1 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        p.lens_note = "相机 RAW 无色彩矩阵, 已用单位阵占位\n".into();
    }
    Ok(p)
}

/// 相机 RAW 帧源: 与 DngSource 并列, 整帧解码后分带去马赛克。
pub struct CameraRawSource {
    pub paths: Vec<PathBuf>,
    pub metas: Vec<RawMeta>,
    pub probes: Vec<dng::Probe>,
    pub hot_filter: bool,
    /// 混合帧组内允许各 RAW 显示尺寸不同 (MixedSource 逐帧归一);
    /// 整组相机 RAW 路径保持严格同尺寸。
    pub varied_sizes: bool,
    /// 暗场坏点表 (calib::find_defects), 与 DngSource 同语义
    pub defects: Option<std::sync::Arc<Vec<u32>>>,
    /// CFA 拜耳域逐像素校准 (calib::CfaCalib); Some 时去马赛克
    /// 前校准为 f32 平面。解码缓存仍存 u16 (热像素/坏点处理后),
    /// 校准在缓存命中/解码后统一施加, 不进缓存。
    pub cfa: Option<std::sync::Arc<crate::calib::CfaCalib>>,
    cur: i32,
    /// 解码后元数据组装的 Probe: 黑电平等字段 LibRaw 在 unpack 后
    /// 才算出 (佳能遮蔽像素/富士), probe 阶段不可信, 以此为准。
    cur_probe: Option<dng::Probe>,
    full_bayer: Option<Vec<u16>>,
    /// 解码缓存 (目录, 本次运行标签): 与 DngSource 同口径的落盘
    /// u16 Bayer。相机 RAW 无分带熵解码, 而累积 pass A/B 按带
    /// 并行、每带每帧调 begin_band_frame —— 无缓存时每带都整帧
    /// 重解 LibRaw (4040 行高: 检测 1 + pass A 8 带 + pass B 32 带
    /// ≈ 41 次/帧), 且解码串行锁把它们全部排队。缓存存的是
    /// 热像素过滤+坏点修复后的 Bayer (本次运行内口径固定),
    /// 分带读取与整帧路径逐值一致。
    cache: Option<(PathBuf, String)>,
    region: Option<(Vec<u16>, i32, i32, i32)>, // bayer, ox, oy, stride
    full_f32: Option<Vec<f32>>,
    region_f32: Option<(Vec<f32>, i32, i32, i32)>,
    /// 解码后 Probe (黑电平以 unpack 后为准) 按帧共享: fork 间
    /// 共用, 缓存命中时不必为拿 Probe 再解一次。
    decoded_probes: std::sync::Arc<std::sync::Mutex<Vec<Option<dng::Probe>>>>,
}

impl CameraRawSource {
    pub fn new(paths: Vec<PathBuf>, hot_filter: bool) -> LRes<CameraRawSource> {
        Self::new_inner(paths, hot_filter, false)
    }
    pub fn new_varied(paths: Vec<PathBuf>, hot_filter: bool) -> LRes<CameraRawSource> {
        Self::new_inner(paths, hot_filter, true)
    }
    fn new_inner(paths: Vec<PathBuf>, hot_filter: bool, varied_sizes: bool) -> LRes<CameraRawSource> {
        if paths.is_empty() {
            return Err("相机 RAW 帧列表为空".into());
        }
        let mut metas = Vec::with_capacity(paths.len());
        let mut probes = Vec::with_capacity(paths.len());
        for (i, path) in paths.iter().enumerate() {
            let meta = probe(path)
                .map_err(|e| format!("第 {} 张相机 RAW 探测失败: {}", i + 1, e))?;
            let pr = meta_to_probe(&meta)
                .map_err(|e| format!("第 {} 张相机 RAW 不支持: {}", i + 1, e))?;
            if !varied_sizes {
            if let Some(first) = probes.first() {
                let first: &dng::Probe = first;
                if pr.display_width != first.display_width
                    || pr.display_height != first.display_height
                {
                    return Err(format!(
                        "相机 RAW 第 {} 帧尺寸不一致: {}x{}, 基准 {}x{}; 请分组处理",
                        i + 1,
                        pr.display_width,
                        pr.display_height,
                        first.display_width,
                        first.display_height
                    ));
                }
            }
            }
            metas.push(meta);
            probes.push(pr);
        }
        let n = paths.len();
        Ok(CameraRawSource {
            paths,
            metas,
            probes,
            hot_filter,
            varied_sizes,
            defects: None,
            cfa: None,
            cur: -1,
            cur_probe: None,
            full_bayer: None,
            cache: None,
            region: None,
            full_f32: None,
            region_f32: None,
            decoded_probes: std::sync::Arc::new(std::sync::Mutex::new(vec![None; n])),
        })
    }
    /// 启用解码缓存 (调用方负责先确认磁盘空间, 结束后清理)。
    pub fn enable_cache(&mut self, dir: &std::path::Path, tag: &str) {
        self.cache = Some((dir.to_path_buf(), tag.to_string()));
    }

    pub fn cache_tag(&self) -> Option<(PathBuf, String)> {
        self.cache.clone()
    }

    fn cache_file(&self, idx: i32) -> Option<PathBuf> {
        self.cache
            .as_ref()
            .map(|(d, t)| d.join(format!("sfbayer_{}_{}.u16", t, idx)))
    }

    fn cache_write(&self, idx: i32, bayer: &[u16]) {
        use std::io::Write;
        let f = match self.cache_file(idx) {
            Some(f) => f,
            None => return,
        };
        if let Ok(m) = std::fs::metadata(&f) {
            if m.len() == bayer.len() as u64 * 2 {
                return;
            }
        }
        let part = f.with_extension("part");
        let ok = (|| -> std::io::Result<()> {
            let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
            let mut buf = Vec::with_capacity(1 << 16);
            for ch in bayer.chunks(1 << 15) {
                buf.clear();
                for v in ch {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                w.write_all(&buf)?;
            }
            w.flush()?;
            Ok(())
        })();
        if ok.is_ok() && std::fs::rename(&part, &f).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&f);
    }

    /// 从缓存读矩形 [ex0,ex1)×[ey0,ey1); 不可用返回 None。
    fn cache_region(&self, idx: i32, p: &dng::Probe, ex0: i32, ey0: i32, ex1: i32, ey1: i32) -> Option<Vec<u16>> {
        use std::io::{Read, Seek, SeekFrom};
        let path = self.cache_file(idx)?;
        let mut f = std::fs::File::open(&path).ok()?;
        let (w, h) = (p.width as u64, p.height as u64);
        if f.metadata().ok()?.len() != w * h * 2 || ex0 < 0 || ey0 < 0 || ex1 > p.width || ey1 > p.height || ex1 <= ex0 || ey1 <= ey0 {
            return None;
        }
        let (rw, rh) = ((ex1 - ex0) as usize, (ey1 - ey0) as usize);
        let mut out = vec![0u16; rw * rh];
        let mut bytes = vec![0u8; if ex0 == 0 && ex1 == p.width { rw * rh * 2 } else { rw * 2 }];
        if ex0 == 0 && ex1 == p.width {
            f.seek(SeekFrom::Start(ey0 as u64 * w * 2)).ok()?;
            f.read_exact(&mut bytes).ok()?;
            for (o, c) in out.iter_mut().zip(bytes.chunks_exact(2)) {
                *o = u16::from_le_bytes([c[0], c[1]]);
            }
        } else {
            for row in 0..rh {
                let off = ((ey0 as u64 + row as u64) * w + ex0 as u64) * 2;
                f.seek(SeekFrom::Start(off)).ok()?;
                f.read_exact(&mut bytes).ok()?;
                for (o, c) in out[row * rw..(row + 1) * rw].iter_mut().zip(bytes.chunks_exact(2)) {
                    *o = u16::from_le_bytes([c[0], c[1]]);
                }
            }
        }
        Some(out)
    }

    /// u16 Bayer -> CFA 校准 f32 平面 (无校准时 None)。
    /// 相机 RAW 探针无增益图, 平场/增益图互斥问题不存在。
    fn cfa_plane(
        &self,
        bayer: &[u16],
        ox: i32,
        oy: i32,
        stride: i32,
        p: &dng::Probe,
    ) -> LRes<Option<Vec<f32>>> {
        match &self.cfa {
            Some(cfa) => Ok(Some(cfa.apply_region(bayer, ox, oy, stride, p)?)),
            None => Ok(None),
        }
    }

    fn decoded_probe(&self, idx: i32) -> Option<dng::Probe> {
        self.decoded_probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(idx as usize)
            .cloned()
            .flatten()
    }
}

impl LinearSource for CameraRawSource {
    fn count(&self) -> i32 {
        self.paths.len() as i32
    }
    fn width(&self) -> i32 {
        self.probes[0].display_width
    }
    fn height(&self) -> i32 {
        self.probes[0].display_height
    }
    fn is_raw(&self, _index: i32) -> bool {
        true
    }
    fn begin_frame(&mut self, index: i32) -> LRes<()> {
        self.cur = -1;
        self.cur_probe = None;
        self.full_bayer = None;
        self.region = None;
        self.full_f32 = None;
        self.region_f32 = None;
        if index >= 0 && (index as usize) < self.paths.len() {
            if let Some(p) = self.decoded_probe(index) {
                if let Some(bayer) = self.cache_region(index, &p, 0, 0, p.width, p.height) {
                    self.cur = index;
                    self.full_f32 = self.cfa_plane(&bayer, 0, 0, p.width, &p)?;
                    if self.full_f32.is_none() {
                        self.full_bayer = Some(bayer);
                    }
                    self.cur_probe = Some(p);
                    return Ok(());
                }
            }
        }
        let path = self
            .paths
            .get(index as usize)
            .ok_or_else(|| format!("相机 RAW 帧索引越界: {}", index))?
            .clone();
        let (meta, kind, mut bayer) = decode(&path)?;
        if kind != 0 {
            return Err(format!(
                "第 {} 张相机 RAW 数据为 {} 通道而非 Bayer 单通道 ({}), 第一版不支持; \
                 像素偏移移/mRAW/sRAW/小尺寸无损档请改用标准 RAW 档位",
                index + 1,
                kind_name(kind),
                path.display()
            ));
        }
        self.cur = index;
        let p = meta_to_probe(&meta)?;
        if self.hot_filter {
            dng::filter_hot_pixels(&mut bayer, &p);
        }
        if let Some(d) = &self.defects {
            crate::calib::repair_defects(&mut bayer, d, p.width, 0, 0, p.width);
        }
        if self.cache.is_some() {
            self.cache_write(index, &bayer);
        }
        self.decoded_probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())[index as usize] = Some(p.clone());
        self.full_f32 = self.cfa_plane(&bayer, 0, 0, p.width, &p)?;
        if self.full_f32.is_none() {
            self.full_bayer = Some(bayer);
        }
        self.cur_probe = Some(p);
        Ok(())
    }
    fn begin_band_frame(&mut self, index: i32, y0: i32, y1: i32) -> LRes<()> {
        // 有缓存且该帧已解码过: 只读本带矩形 (含去马赛克上下文
        // 由 decode_band_to_planar_region 按 ox/oy 处理, 与
        // DngSource 分带同口径; 缓存已含热像素/坏点处理, 不重做)。
        // 无缓存时整帧解码 (LibRaw 无分带熵解码)。
        self.cur = -1;
        self.cur_probe = None;
        self.full_bayer = None;
        self.region = None;
        self.full_f32 = None;
        self.region_f32 = None;
        if index >= 0 && (index as usize) < self.paths.len() {
            if let Some(p) = self.decoded_probe(index) {
                let rect = dng::display_band_to_storage_rect(&p, y0, y1);
                let (sx0, sy0, sx1, sy1) = (rect[0], rect[1], rect[2], rect[3]);
                if let Some(bayer) = self.cache_region(index, &p, sx0, sy0, sx1, sy1) {
                    self.cur = index;
                    match self.cfa_plane(&bayer, sx0, sy0, sx1 - sx0, &p)? {
                        Some(plane) => {
                            self.region_f32 = Some((plane, sx0, sy0, sx1 - sx0));
                        }
                        None => {
                            self.region = Some((bayer, sx0, sy0, sx1 - sx0));
                        }
                    }
                    self.cur_probe = Some(p);
                    return Ok(());
                }
            }
        }
        self.begin_frame(index)
    }
    fn read_band(
        &mut self,
        y0: i32,
        y1: i32,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
    ) -> LRes<()> {
        if self.cur < 0 {
            return Err("相机 RAW read_band 前未 begin_frame".into());
        }
        let p = self.cur_probe.clone().ok_or("相机 RAW 未解码")?;
        checked_band_len(p.display_width, p.display_height, y0, y1, out_r, out_g, out_b, "相机 RAW")?;
        if let Some(plane) = &self.full_f32 {
            dng::decode_band_to_planar_f32(plane, &p, y0, y1, out_r, out_g, out_b);
        } else if let Some((plane, ox, oy, stride)) = &self.region_f32 {
            dng::decode_band_to_planar_f32_region(plane, &p, *ox, *oy, *stride, y0, y1, out_r, out_g, out_b);
        } else if let Some(bayer) = &self.full_bayer {
            dng::decode_band_to_planar(bayer, &p, y0, y1, out_r, out_g, out_b);
        } else if let Some((bayer, ox, oy, stride)) = &self.region {
            dng::decode_band_to_planar_region(bayer, &p, *ox, *oy, *stride, y0, y1, out_r, out_g, out_b);
        } else {
            return Err("相机 RAW 未解码".into());
        }
        Ok(())
    }
    fn end_frame(&mut self) {
        self.cur = -1;
        self.cur_probe = None;
        self.full_bayer = None;
        self.region = None;
        self.full_f32 = None;
        self.region_f32 = None;
    }
    fn set_calib_detect(&mut self, detect: bool) {
        if let Some(cfa) = &self.cfa {
            cfa.set_detect_mode(detect);
        }
    }
    fn fork(&self) -> Option<Box<dyn LinearSource>> {
        Some(Box::new(self.forked()))
    }
}

impl CameraRawSource {
    /// 状态独立的副本 (MixedSource fork 用)。
    pub fn forked(&self) -> CameraRawSource {
        CameraRawSource {
            paths: self.paths.clone(),
            metas: self.metas.clone(),
            probes: self.probes.clone(),
            hot_filter: self.hot_filter,
            varied_sizes: self.varied_sizes,
            defects: self.defects.clone(),
            cfa: self.cfa.clone(),
            cur: -1,
            cur_probe: None,
            full_bayer: None,
            cache: self.cache.clone(),
            region: None,
            full_f32: None,
            region_f32: None,
            decoded_probes: self.decoded_probes.clone(),
        }
    }
}

