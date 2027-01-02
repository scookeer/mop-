//! SPCC 真路线 (opt-in, 默认关): plate solving + Gaia 星表 BP-RP 回归标定。
//!
//! 链条: 星点检测 (detector) -> 四边形哈希匹配 (astrometry.net 思路自研,
//! 未抄其 GPL 代码) -> 切平面仿射 WCS -> 星表匹配星孔径测光 ->
//! log(R/G)、log(B/G) 对 Gaia BP-RP 鲁棒线性回归 -> 三通道增益
//! (以 BP-RP=0.82 约 G2V 星为中性参考)。
//!
//! 诚实边界: 这不是 PixInsight/Siril 的光谱积分 SPCC (那需要 BP/RP
//! 平均光谱 + 传感器 QE 曲线, 星表 10GB 级); 本模块是 BP-RP 色指数
//! 回归, 增益精度受传感器曲线未知限制在百分之几量级。无解时回退
//! 「星色中位中性化」近似, 结果标签明确写 approx-not-spcc, 不冒充。
//!
//! 星表数据: Gaia DR3 抽取, CC BY-NC 3.0 IGO (非商业, 须署名
//! ESA/Gaia DPAC; 商用须先向 ESA 申请授权)。本模块只读本地星表包,
//! 不内置任何星表数据。

use std::collections::HashMap;

// ---------- 星表 ----------

#[derive(Debug, Clone, Copy)]
pub struct CatStar {
    pub ra: f64,      // deg
    pub dec: f64,     // deg
    pub g: f32,       // Gaia G 星等
    pub bp_rp: f32,   // NaN = 缺失
}

/// 星表包格式 v2 (小端, v68.32 随附基础包):
///   magic "SFSPCC02" | u32 n_cells | u32 n_stars | f32 g_limit
///     | u32 data_release (3=Gaia DR3) | u32 crc32(cell 表+记录) | u32 保留
///   cell 表: 每格 { f32 ra0, f32 dec0, u32 offset, u32 count } (16B)
///     格: dec 1° 带, ra 宽 1/cos(dec 带中心) 度 (极区封顶 30°)
///   记录: 每星 8B { i16 dx, i16 dy, i16 g_milli, i16 bprp_milli }
///     dx = (ra-ra0)*cos(dec)*3600*4 (0.25" LSB), dy = (dec-dec0)*3600*4
///     bprp_milli = 32767 表示缺失。格内按 g 升序。
/// v1 (SFSPCC01, 头 20B, 无版本/校验) 仍可读, data_release=0。
/// 数据署名/授权见 assets/spcc/NOTICE-GAIA.txt (CC BY-NC 3.0 IGO,
/// 商用须事先向 ESA 申请授权, 未确认前不得商用分发)。
pub const PACK_MAGIC: &[u8; 8] = b"SFSPCC01";
pub const PACK_MAGIC_V2: &[u8; 8] = b"SFSPCC02";
pub const PACK_DATA_RELEASE: u32 = 3; // Gaia DR3

/// CRC-32 (IEEE, 与 Python binascii.crc32 / Java CRC32 同口径)。
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

fn cell_ra_width(dec_band: i32) -> f64 {
    let center = dec_band as f64 + 0.5;
    let c = center.to_radians().cos().abs().max(0.034);
    (1.0 / c).min(30.0)
}

fn cell_of(ra: f64, dec: f64) -> (f64, f64) {
    let band = dec.floor().clamp(-90.0, 89.0) as i32;
    let width = cell_ra_width(band);
    let ra_norm = ra.rem_euclid(360.0);
    let ra0 = (ra_norm / width).floor() * width;
    (ra0, band as f64)
}

pub fn pack_catalog(stars: &[CatStar], g_limit: f32) -> Vec<u8> {
    let mut cells: HashMap<(i64, i64), Vec<&CatStar>> = HashMap::new();
    for s in stars {
        if s.g > g_limit || !s.ra.is_finite() || !s.dec.is_finite() {
            continue;
        }
        let (ra0, dec0) = cell_of(s.ra, s.dec);
        cells
            .entry(((ra0 * 1000.0) as i64, (dec0 * 1000.0) as i64))
            .or_default()
            .push(s);
    }
    let mut keys: Vec<(i64, i64)> = cells.keys().cloned().collect();
    keys.sort();
    let n_stars: usize = cells.values().map(|v| v.len()).sum();
    let mut table = Vec::with_capacity(keys.len() * 16);
    let header_len = 32 + keys.len() * 16;
    let mut offset = header_len as u32;
    let mut records = Vec::with_capacity(n_stars * 8);
    for k in &keys {
        let ra0 = k.0 as f64 / 1000.0;
        let dec0 = k.1 as f64 / 1000.0;
        let mut v = cells[k].clone();
        v.sort_by(|a, b| a.g.partial_cmp(&b.g).unwrap_or(std::cmp::Ordering::Equal));
        table.extend_from_slice(&(ra0 as f32).to_le_bytes());
        table.extend_from_slice(&(dec0 as f32).to_le_bytes());
        table.extend_from_slice(&offset.to_le_bytes());
        table.extend_from_slice(&(v.len() as u32).to_le_bytes());
        for s in &v {
            let mut dra = s.ra.rem_euclid(360.0) - ra0;
            if dra > 180.0 {
                dra -= 360.0;
            }
            let dx = (dra * s.dec.to_radians().cos() * 14400.0)
                .round()
                .clamp(-32768.0, 32767.0) as i16;
            let dy = ((s.dec - dec0) * 14400.0).round().clamp(-32768.0, 32767.0) as i16;
            let gm = (s.g * 1000.0).round().clamp(-32768.0, 32767.0) as i16;
            let bm = if s.bp_rp.is_finite() {
                (s.bp_rp * 1000.0).round().clamp(-32768.0, 32766.0) as i16
            } else {
                32767
            };
            for x in [dx, dy, gm, bm] {
                records.extend_from_slice(&x.to_le_bytes());
            }
        }
        offset += (v.len() * 8) as u32;
    }
    let mut payload = table;
    payload.extend_from_slice(&records);
    let mut out = Vec::with_capacity(32 + payload.len());
    out.extend_from_slice(PACK_MAGIC_V2);
    out.extend_from_slice(&(keys.len() as u32).to_le_bytes());
    out.extend_from_slice(&(n_stars as u32).to_le_bytes());
    out.extend_from_slice(&g_limit.to_le_bytes());
    out.extend_from_slice(&PACK_DATA_RELEASE.to_le_bytes());
    out.extend_from_slice(&crc32(&payload).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

pub struct Catalog {
    pub stars: Vec<CatStar>, // 按格、格内 g 升序; 全局非星等序
    pub g_limit: f32,
    pub data_release: u32, // 3=Gaia DR3; v1 包为 0 (未知)
    pub crc32: Option<u32>, // v2 包校验值 (已验); v1 为 None
}

pub fn unpack_catalog(data: &[u8]) -> Result<Catalog, String> {
    if data.len() < 20 {
        return Err("星表包太短".into());
    }
    let rd_u32 = |o: usize| -> u32 {
        u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
    };
    let (header_len, data_release, crc_expected) = if &data[0..8] == PACK_MAGIC_V2 {
        if data.len() < 32 {
            return Err("星表包 v2 头不完整".into());
        }
        (32usize, rd_u32(20), Some(rd_u32(24)))
    } else if &data[0..8] == PACK_MAGIC {
        (20usize, 0u32, None)
    } else {
        return Err("星表包 magic 不符".into());
    };
    if let Some(c) = crc_expected {
        if crc32(&data[header_len..]) != c {
            return Err("星表包 CRC32 校验失败 (文件损坏)".into());
        }
    }
    let rd_f32 = |o: usize| -> f32 {
        f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
    };
    let n_cells = rd_u32(8) as usize;
    let n_stars = rd_u32(12) as usize;
    let g_limit = rd_f32(16);
    if header_len + n_cells * 16 > data.len() || n_stars > 200_000_000 {
        return Err("星表包头损坏".into());
    }
    let mut stars = Vec::with_capacity(n_stars);
    for i in 0..n_cells {
        let o = header_len + i * 16;
        let (ra0, dec0) = (rd_f32(o) as f64, rd_f32(o + 4) as f64);
        let (off, cnt) = (rd_u32(o + 8) as usize, rd_u32(o + 12) as usize);
        if off + cnt * 8 > data.len() {
            return Err("星表包记录越界".into());
        }
        for j in 0..cnt {
            let r = off + j * 8;
            let rd_i16 = |k: usize| i16::from_le_bytes([data[r + k], data[r + k + 1]]);
            let (dx, dy, gm, bm) = (rd_i16(0), rd_i16(2), rd_i16(4), rd_i16(6));
            let dec = dec0 + dy as f64 / 14400.0;
            let cosd = dec.to_radians().cos();
            let ra = if cosd.abs() > 1e-6 {
                (ra0 + dx as f64 / 14400.0 / cosd).rem_euclid(360.0)
            } else {
                ra0
            };
            stars.push(CatStar {
                ra,
                dec,
                g: gm as f32 / 1000.0,
                bp_rp: if bm == 32767 { f32::NAN } else { bm as f32 / 1000.0 },
            });
        }
    }
    Ok(Catalog { stars, g_limit, data_release, crc32: crc_expected })
}

/// 格级按需锥提取: 只解码与锥相交的格 (基础包 1.25M 星全量物化
/// 约 30MB, 锥内通常数千星)。CRC 仍全包校验。返回
/// (锥内星按 g 升序截断, data_release, crc32)。
pub fn cone_from_pack(
    data: &[u8],
    ra: f64,
    dec: f64,
    radius_deg: f64,
    limit: usize,
) -> Result<(Vec<CatStar>, u32, Option<u32>), String> {
    if data.len() < 20 {
        return Err("星表包太短".into());
    }
    let rd_u32 = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let rd_f32 = |o: usize| f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let (header_len, data_release, crc_expected) = if &data[0..8] == PACK_MAGIC_V2 {
        if data.len() < 32 {
            return Err("星表包 v2 头不完整".into());
        }
        (32usize, rd_u32(20), Some(rd_u32(24)))
    } else if &data[0..8] == PACK_MAGIC {
        (20usize, 0u32, None)
    } else {
        return Err("星表包 magic 不符".into());
    };
    if let Some(c) = crc_expected {
        if crc32(&data[header_len..]) != c {
            return Err("星表包 CRC32 校验失败 (文件损坏)".into());
        }
    }
    let n_cells = rd_u32(8) as usize;
    if header_len + n_cells * 16 > data.len() {
        return Err("星表包头损坏".into());
    }
    let center = radec_unit(ra, dec);
    let cos_r = radius_deg.to_radians().cos();
    // 格中心角距 < 半径 + 格对角余量 (1.6°) 才解码
    let cos_cell = (radius_deg + 1.6).to_radians().cos();
    let mut out: Vec<CatStar> = Vec::new();
    for i in 0..n_cells {
        let o = header_len + i * 16;
        let (ra0, dec0) = (rd_f32(o) as f64, rd_f32(o + 4) as f64);
        let (off, cnt) = (rd_u32(o + 8) as usize, rd_u32(o + 12) as usize);
        let band = dec0 as i32;
        let cell_center = radec_unit(ra0 + cell_ra_width(band) / 2.0, dec0 + 0.5);
        if cell_center[0] * center[0] + cell_center[1] * center[1] + cell_center[2] * center[2]
            < cos_cell
        {
            continue;
        }
        if off + cnt * 8 > data.len() {
            return Err("星表包记录越界".into());
        }
        for j in 0..cnt {
            let r = off + j * 8;
            let rd_i16 = |k: usize| i16::from_le_bytes([data[r + k], data[r + k + 1]]);
            let (dx, dy, gm, bm) = (rd_i16(0), rd_i16(2), rd_i16(4), rd_i16(6));
            let sdec = dec0 + dy as f64 / 14400.0;
            let cosd = sdec.to_radians().cos();
            let sra = if cosd.abs() > 1e-6 {
                (ra0 + dx as f64 / 14400.0 / cosd).rem_euclid(360.0)
            } else {
                ra0
            };
            let u = radec_unit(sra, sdec);
            if u[0] * center[0] + u[1] * center[1] + u[2] * center[2] >= cos_r {
                out.push(CatStar {
                    ra: sra,
                    dec: sdec,
                    g: gm as f32 / 1000.0,
                    bp_rp: if bm == 32767 { f32::NAN } else { bm as f32 / 1000.0 },
                });
            }
        }
    }
    out.sort_by(|a, b| a.g.partial_cmp(&b.g).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(limit);
    Ok((out, data_release, crc_expected))
}

impl Catalog {
    /// 锥形提取 (中心 ra/dec 度, 半径度), 按 g 升序, 截断 limit。
    pub fn cone(&self, ra: f64, dec: f64, radius_deg: f64, limit: usize) -> Vec<CatStar> {
        let c = radec_unit(ra, dec);
        let cos_r = radius_deg.to_radians().cos();
        let mut v: Vec<CatStar> = self
            .stars
            .iter()
            .filter(|s| {
                let u = radec_unit(s.ra, s.dec);
                u[0] * c[0] + u[1] * c[1] + u[2] * c[2] >= cos_r
            })
            .cloned()
            .collect();
        v.sort_by(|a, b| a.g.partial_cmp(&b.g).unwrap_or(std::cmp::Ordering::Equal));
        v.truncate(limit);
        v
    }
}

// ---------- 天球几何 ----------

pub fn radec_unit(ra: f64, dec: f64) -> [f64; 3] {
    let (r, d) = (ra.to_radians(), dec.to_radians());
    [d.cos() * r.cos(), d.cos() * r.sin(), d.sin()]
}

/// 心射投影切平面坐标 (度): xi 东, eta 北。
pub fn tangent_xy(ra: f64, dec: f64, ra0: f64, dec0: f64) -> (f64, f64) {
    let u = radec_unit(ra, dec);
    let c = radec_unit(ra0, dec0);
    let (r0, d0) = (ra0.to_radians(), dec0.to_radians());
    let east = [-r0.sin(), r0.cos(), 0.0];
    let north = [-d0.sin() * r0.cos(), -d0.sin() * r0.sin(), d0.cos()];
    let den = (u[0] * c[0] + u[1] * c[1] + u[2] * c[2]).max(1e-9);
    let xi = (u[0] * east[0] + u[1] * east[1] + u[2] * east[2]) / den;
    let eta = (u[0] * north[0] + u[1] * north[1] + u[2] * north[2]) / den;
    (xi.to_degrees(), eta.to_degrees())
}

pub fn tangent_inv(xi: f64, eta: f64, ra0: f64, dec0: f64) -> (f64, f64) {
    let (x, y) = (xi.to_radians(), eta.to_radians());
    let (r0, d0) = (ra0.to_radians(), dec0.to_radians());
    let rho = (x * x + y * y).sqrt();
    if rho == 0.0 {
        return (ra0, dec0);
    }
    let c = rho.atan();
    let dec = (c.cos() * d0.sin() + y * c.sin() * d0.cos() / rho).asin();
    let ra = r0 + (x * c.sin()).atan2(rho * d0.cos() * c.cos() - y * d0.sin() * c.sin());
    (ra.to_degrees().rem_euclid(360.0), dec.to_degrees())
}

// ---------- 四边形哈希 plate solver ----------

#[derive(Debug, Clone)]
pub struct Wcs {
    pub ra: f64,           // 图像中心 RA 度
    pub dec: f64,          // 图像中心 Dec 度
    pub arcsec_px: f64,
    pub rot_deg: f64,      // 切平面 xi 轴在图像中的方向角
    pub parity: i32,       // +1 常规, -1 镜像
    pub affine: [f64; 6],  // 切平面(度, eta 已乘 parity) -> 像素: [a b tx; c d ty]
    pub hint_ra: f64,
    pub hint_dec: f64,
    pub inliers: usize,
    pub resid_med_px: f64,
    pub resid_p90_px: f64,
}

const BIN: f64 = 0.012;

type QuadKey = [f64; 4];

fn quad_invariants(pts: &[(f64, f64)], idx: &[usize]) -> Vec<(QuadKey, [usize; 4])> {
    let mut out = Vec::new();
    let n = idx.len();
    for ai in 0..n {
        for bi in (ai + 1)..n {
            let (a, b) = (pts[idx[ai]], pts[idx[bi]]);
            let d = (b.0 - a.0, b.1 - a.1);
            let d2 = d.0 * d.0 + d.1 * d.1;
            if d2 <= 0.0 {
                continue;
            }
            let mut inside: Vec<(usize, f64, f64)> = Vec::new();
            for &pi in idx {
                if pi == idx[ai] || pi == idx[bi] {
                    continue;
                }
                let rel = (pts[pi].0 - a.0, pts[pi].1 - a.1);
                let u = (rel.0 * d.0 + rel.1 * d.1) / d2;
                let v = (rel.0 * d.1 - rel.1 * d.0) / d2;
                if u > 0.02 && u < 0.98 && (u - 0.5) * (u - 0.5) + v * v < 0.24 {
                    inside.push((pi, u, v));
                }
                if inside.len() >= 14 {
                    break; // idx 按亮度序, 只取最亮 14 颗圈内星
                }
            }
            for ci in 0..inside.len() {
                for di in (ci + 1)..inside.len() {
                    let (mut c, mut dd) = (inside[ci], inside[di]);
                    if c.1 > dd.1 {
                        std::mem::swap(&mut c, &mut dd);
                    }
                    out.push(([c.1, c.2, dd.1, dd.2], [idx[ai], idx[bi], c.0, dd.0]));
                }
            }
        }
    }
    out
}

fn similarity(p1: (f64, f64), p2: (f64, f64), q1: (f64, f64), q2: (f64, f64)) -> Option<[f64; 6]> {
    let dp = (p2.0 - p1.0, p2.1 - p1.1);
    let dq = (q2.0 - q1.0, q2.1 - q1.1);
    let den = dp.0 * dp.0 + dp.1 * dp.1;
    if den <= 0.0 {
        return None;
    }
    let a = (dp.0 * dq.0 + dp.1 * dq.1) / den;
    let b = (dp.0 * dq.1 - dp.1 * dq.0) / den;
    // M = [[a,-b],[b,a]]
    Some([
        a,
        -b,
        q1.0 - (a * p1.0 - b * p1.1),
        b,
        a,
        q1.1 - (b * p1.0 + a * p1.1),
    ])
}

fn apply(m: &[f64; 6], p: (f64, f64)) -> (f64, f64) {
    (m[0] * p.0 + m[1] * p.1 + m[2], m[3] * p.0 + m[4] * p.1 + m[5])
}

/// 仿射最小二乘 (正规方程 3x3)。
fn fit_affine(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<[f64; 6]> {
    if src.len() < 3 {
        return None;
    }
    let mut ata = [[0.0f64; 3]; 3];
    let mut atx = [0.0f64; 3];
    let mut aty = [0.0f64; 3];
    for (s, d) in src.iter().zip(dst) {
        let row = [s.0, s.1, 1.0];
        for i in 0..3 {
            for j in 0..3 {
                ata[i][j] += row[i] * row[j];
            }
            atx[i] += row[i] * d.0;
            aty[i] += row[i] * d.1;
        }
    }
    let solve3 = |mut a: [[f64; 3]; 3], mut b: [f64; 3]| -> Option<[f64; 3]> {
        for i in 0..3 {
            let piv = (i..3).max_by(|&x, &y| {
                a[x][i].abs().partial_cmp(&a[y][i].abs()).unwrap_or(std::cmp::Ordering::Equal)
            })?;
            if a[piv][i].abs() < 1e-12 {
                return None;
            }
            a.swap(i, piv);
            b.swap(i, piv);
            for r in (i + 1)..3 {
                let f = a[r][i] / a[i][i];
                for c in i..3 {
                    a[r][c] -= f * a[i][c];
                }
                b[r] -= f * b[i];
            }
        }
        let mut x = [0.0; 3];
        for i in (0..3).rev() {
            let mut s = b[i];
            for c in (i + 1)..3 {
                s -= a[i][c] * x[c];
            }
            x[i] = s / a[i][i];
        }
        Some(x)
    };
    let rx = solve3(ata, atx)?;
    let ry = solve3(ata, aty)?;
    Some([rx[0], rx[1], rx[2], ry[0], ry[1], ry[2]])
}

fn match_pairs(
    m: &[f64; 6],
    cat: &[(f64, f64)],
    det: &[(f64, f64)],
    w: f64,
    h: f64,
    radius: f64,
) -> Vec<(usize, usize, f64)> {
    // 检测星网格索引
    let cell = 16.0f64;
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (i, p) in det.iter().enumerate() {
        grid.entry(((p.0 / cell) as i32, (p.1 / cell) as i32))
            .or_default()
            .push(i);
    }
    let mut pairs = Vec::new();
    for (ci, cp) in cat.iter().enumerate() {
        let q = apply(m, *cp);
        if q.0 < -20.0 || q.0 > w + 20.0 || q.1 < -20.0 || q.1 > h + 20.0 {
            continue;
        }
        let (gx, gy) = ((q.0 / cell) as i32, (q.1 / cell) as i32);
        let mut best: Option<(usize, f64)> = None;
        for oy in -1..=1 {
            for ox in -1..=1 {
                if let Some(v) = grid.get(&(gx + ox, gy + oy)) {
                    for &di in v {
                        let dx = det[di].0 - q.0;
                        let dy = det[di].1 - q.1;
                        let dist = (dx * dx + dy * dy).sqrt();
                        if dist <= radius && best.map_or(true, |(_, bd)| dist < bd) {
                            best = Some((di, dist));
                        }
                    }
                }
            }
        }
        if let Some((di, dist)) = best {
            pairs.push((ci, di, dist));
        }
    }
    // 检测侧去重 (保留最近)
    pairs.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
    let mut seen = std::collections::HashSet::new();
    pairs.retain(|p| seen.insert(p.1));
    pairs
}

/// Hinted solve: cat 为 hint 中心锥内星 (g 升序), det 为检测星像素坐标
/// (亮度降序)。成功要求内点 >= 25 (防假解: 原型中假解内点 <=18)。
pub fn solve_hinted(
    det: &[(f64, f64)],
    cat_stars: &[CatStar],
    hint_ra: f64,
    hint_dec: f64,
    w: i32,
    h: i32,
) -> Option<Wcs> {
    if det.len() < 8 || cat_stars.len() < 8 {
        return None;
    }
    let det_idx: Vec<usize> = (0..det.len().min(50)).collect();
    let det_quads = quad_invariants(det, &det_idx);
    let mut best: Option<([f64; 6], i32, usize)> = None;
    for parity in [1i32, -1] {
        let cat_xy: Vec<(f64, f64)> = cat_stars
            .iter()
            .take(2000)
            .map(|s| {
                let (xi, eta) = tangent_xy(s.ra, s.dec, hint_ra, hint_dec);
                (xi, eta * parity as f64)
            })
            .collect();
        let cat_idx: Vec<usize> = (0..cat_xy.len().min(130)).collect();
        let cat_quads = quad_invariants(&cat_xy, &cat_idx);
        let mut index: HashMap<[i64; 4], Vec<(QuadKey, [usize; 4])>> = HashMap::new();
        for (key, ids) in cat_quads {
            let bk = [
                (key[0] / BIN).floor() as i64,
                (key[1] / BIN).floor() as i64,
                (key[2] / BIN).floor() as i64,
                (key[3] / BIN).floor() as i64,
            ];
            index.entry(bk).or_default().push((key, ids));
        }
        let mut votes: HashMap<(i64, i64, i64, i64), u32> = HashMap::new();
        for (key, dids) in &det_quads {
            let bk = [
                (key[0] / BIN).floor() as i64,
                (key[1] / BIN).floor() as i64,
                (key[2] / BIN).floor() as i64,
                (key[3] / BIN).floor() as i64,
            ];
            for o0 in -1..=1 {
                for o1 in -1..=1 {
                    for o2 in -1..=1 {
                        for o3 in -1..=1 {
                            let k = [bk[0] + o0, bk[1] + o1, bk[2] + o2, bk[3] + o3];
                            if let Some(list) = index.get(&k) {
                                for (ckey, cids) in list {
                                    if (0..4).any(|i| (ckey[i] - key[i]).abs() > 0.02) {
                                        continue;
                                    }
                                    for swap in [false, true] {
                                        let (ca, cb) = if swap {
                                            (cids[1], cids[0])
                                        } else {
                                            (cids[0], cids[1])
                                        };
                                        let m = match similarity(
                                            cat_xy[ca],
                                            cat_xy[cb],
                                            det[dids[0]],
                                            det[dids[1]],
                                        ) {
                                            Some(m) => m,
                                            None => continue,
                                        };
                                        let scale = (m[0] * m[0] + m[3] * m[3]).sqrt();
                                        if !(30.0..=20000.0).contains(&scale) {
                                            continue;
                                        }
                                        let vk = (
                                            (m[2] / 40.0).round() as i64,
                                            (m[5] / 40.0).round() as i64,
                                            (scale.ln() * 50.0).round() as i64,
                                            (m[3].atan2(m[0]) * 50.0).round() as i64,
                                        );
                                        let v = votes.entry(vk).or_insert(0);
                                        *v += 1;
                                        if *v == 3 {
                                            let pairs = match_pairs(
                                                &m,
                                                &cat_xy,
                                                det,
                                                w as f64,
                                                h as f64,
                                                4.0,
                                            );
                                            if best.map_or(true, |(_, _, bi)| pairs.len() > bi) {
                                                best = Some((m, parity, pairs.len()));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if best.map_or(false, |(_, _, bi)| bi >= 120) {
                break;
            }
        }
        if best.map_or(false, |(_, _, bi)| bi >= 120) {
            break;
        }
    }
    let (mut m, parity, _) = best?;
    let cat_xy: Vec<(f64, f64)> = cat_stars
        .iter()
        .take(2000)
        .map(|s| {
            let (xi, eta) = tangent_xy(s.ra, s.dec, hint_ra, hint_dec);
            (xi, eta * parity as f64)
        })
        .collect();
    for radius in [4.0, 2.5, 1.8] {
        let pairs = match_pairs(&m, &cat_xy, det, w as f64, h as f64, radius);
        if pairs.len() < 8 {
            return None;
        }
        let src: Vec<(f64, f64)> = pairs.iter().map(|p| cat_xy[p.0]).collect();
        let dst: Vec<(f64, f64)> = pairs.iter().map(|p| det[p.1]).collect();
        m = fit_affine(&src, &dst)?;
    }
    let pairs = match_pairs(&m, &cat_xy, det, w as f64, h as f64, 2.0);
    if pairs.len() < 25 {
        return None;
    }
    let mut resid: Vec<f64> = pairs.iter().map(|p| p.2).collect();
    resid.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let scale = (m[0] * m[0] + m[3] * m[3]).sqrt(); // px/deg
    // 图像中心 -> 切平面 -> RA/Dec
    let det_m = m[0] * m[4] - m[1] * m[3];
    if det_m.abs() < 1e-12 {
        return None;
    }
    let cx = w as f64 / 2.0 - m[2];
    let cy = h as f64 / 2.0 - m[5];
    let xi = (m[4] * cx - m[1] * cy) / det_m;
    let eta = (-m[3] * cx + m[0] * cy) / det_m * parity as f64;
    let (ra, dec) = tangent_inv(xi, eta, hint_ra, hint_dec);
    Some(Wcs {
        ra,
        dec,
        arcsec_px: 3600.0 / scale,
        rot_deg: m[3].atan2(m[0]).to_degrees(),
        parity,
        affine: m,
        hint_ra,
        hint_dec,
        inliers: pairs.len(),
        resid_med_px: resid[resid.len() / 2],
        resid_p90_px: resid[(resid.len() as f64 * 0.9) as usize],
    })
}

impl Wcs {
    /// 星表星 -> 像素坐标。
    pub fn project(&self, ra: f64, dec: f64) -> (f64, f64) {
        let (xi, eta) = tangent_xy(ra, dec, self.hint_ra, self.hint_dec);
        apply(&self.affine, (xi, eta * self.parity as f64))
    }
}

// ---------- 孔径测光 + BP-RP 回归 ----------

#[derive(Debug, Clone)]
pub struct SpccResult {
    pub gains: [f64; 3], // R,G,B (G=1)
    pub n_stars: usize,
    pub coef_r: [f64; 2],
    pub coef_b: [f64; 2],
    pub sigma_r: f64,
    pub sigma_b: f64,
    pub label: &'static str, // "gaia-bprp-regression" 或 "approx-starcolor-not-spcc"
}

pub const REF_BP_RP: f64 = 0.82;

fn aperture_flux(planes: &[&[f32]; 3], w: i32, h: i32, x: f64, y: f64) -> Option<([f64; 3], f64)> {
    let (r_ap, r_in, r_out) = (6i32, 10i32, 16i32);
    let (xi, yi) = (x.round() as i32, y.round() as i32);
    if xi < r_out || yi < r_out || xi >= w - r_out || yi >= h - r_out {
        return None;
    }
    let mut flux = [0.0f64; 3];
    let mut peak_g = 0.0f64;
    for c in 0..3 {
        let mut ann: Vec<f64> = Vec::with_capacity(700);
        let mut ap_sum = 0.0f64;
        let mut ap_n = 0usize;
        for dy in -r_out..=r_out {
            for dx in -r_out..=r_out {
                let r = ((dx * dx + dy * dy) as f64).sqrt();
                let v = planes[c][((yi + dy) * w + (xi + dx)) as usize] as f64;
                if r <= r_ap as f64 {
                    ap_sum += v;
                    ap_n += 1;
                    if c == 1 && v > peak_g {
                        peak_g = v;
                    }
                } else if r >= r_in as f64 {
                    ann.push(v);
                }
            }
        }
        ann.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let bg = ann[ann.len() / 2];
        flux[c] = ap_sum - bg * ap_n as f64;
    }
    Some((flux, peak_g))
}

fn robust_line(x: &[f64], y: &[f64]) -> ([f64; 2], f64) {
    let n = x.len();
    let mut wgt = vec![1.0f64; n];
    let mut coef = [0.0, 0.0];
    let mut sigma = 0.0;
    for _ in 0..6 {
        let (mut sw, mut swx, mut swxx, mut swy, mut swxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for i in 0..n {
            sw += wgt[i];
            swx += wgt[i] * x[i];
            swxx += wgt[i] * x[i] * x[i];
            swy += wgt[i] * y[i];
            swxy += wgt[i] * x[i] * y[i];
        }
        let den = sw * swxx - swx * swx;
        if den.abs() < 1e-12 {
            break;
        }
        coef[1] = (sw * swxy - swx * swy) / den;
        coef[0] = (swy - coef[1] * swx) / sw;
        let mut res: Vec<f64> = (0..n).map(|i| y[i] - coef[0] - coef[1] * x[i]).collect();
        let mut sorted = res.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let med = sorted[n / 2];
        let mut dev: Vec<f64> = res.iter().map(|r| (r - med).abs()).collect();
        dev.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        sigma = 1.4826 * dev[n / 2] + 1e-9;
        for i in 0..n {
            let t = res[i] / (2.5 * sigma);
            wgt[i] = 1.0 / (1.0 + t * t);
        }
        res.clear();
    }
    (coef, sigma)
}

/// 真路线标定: WCS + 星表匹配 + 孔径测光 + BP-RP 回归。
/// full_scale: 平面饱和值 (lin16=65535)。g_max: 测光星等上限
/// (原型实测 G<13 残差 sigma 约 0.17-0.19, G<12 约 0.12-0.14)。
pub fn calibrate(
    planes: &[&[f32]; 3],
    w: i32,
    h: i32,
    wcs: &Wcs,
    cat_stars: &[CatStar],
    full_scale: f64,
    g_max: f32,
) -> Option<SpccResult> {
    // 投影 + 孤立性 (25px 内无更亮星表星)
    let mut cand: Vec<(usize, f64, f64)> = Vec::new();
    for (i, s) in cat_stars.iter().enumerate() {
        if s.g > g_max || s.g < 8.0 || !s.bp_rp.is_finite() || !(-0.5..3.0).contains(&s.bp_rp) {
            continue;
        }
        let (x, y) = wcs.project(s.ra, s.dec);
        if x > 20.0 && x < w as f64 - 20.0 && y > 20.0 && y < h as f64 - 20.0 {
            cand.push((i, x, y));
        }
    }
    let mut crowded = vec![false; cand.len()];
    let cell = 25.0f64;
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (k, c) in cand.iter().enumerate() {
        grid.entry(((c.1 / cell) as i32, (c.2 / cell) as i32))
            .or_default()
            .push(k);
    }
    for (k, c) in cand.iter().enumerate() {
        let (gx, gy) = ((c.1 / cell) as i32, (c.2 / cell) as i32);
        for oy in -1..=1 {
            for ox in -1..=1 {
                if let Some(v) = grid.get(&(gx + ox, gy + oy)) {
                    for &o in v {
                        if o != k
                            && cat_stars[cand[o].0].g < cat_stars[c.0].g
                            && (cand[o].1 - c.1).powi(2) + (cand[o].2 - c.2).powi(2) < 625.0
                        {
                            crowded[k] = true;
                        }
                    }
                }
            }
        }
    }
    let (mut xs, mut lr, mut lb) = (Vec::new(), Vec::new(), Vec::new());
    for (k, c) in cand.iter().enumerate() {
        if crowded[k] {
            continue;
        }
        if let Some((flux, peak)) = aperture_flux(planes, w, h, c.1, c.2) {
            if peak >= 0.98 * full_scale || flux.iter().any(|f| *f <= 0.0) {
                continue;
            }
            let (r, b) = ((flux[0] / flux[1]).ln(), (flux[2] / flux[1]).ln());
            if r.abs() < 1.5 && b.abs() < 1.5 {
                xs.push(cat_stars[c.0].bp_rp as f64);
                lr.push(r);
                lb.push(b);
            }
        }
    }
    if xs.len() < 30 {
        return None;
    }
    let (cr, sr) = robust_line(&xs, &lr);
    let (cb, sb) = robust_line(&xs, &lb);
    Some(SpccResult {
        gains: [
            (-(cr[0] + cr[1] * REF_BP_RP)).exp(),
            1.0,
            (-(cb[0] + cb[1] * REF_BP_RP)).exp(),
        ],
        n_stars: xs.len(),
        coef_r: cr,
        coef_b: cb,
        sigma_r: sr,
        sigma_b: sb,
        label: "gaia-bprp-regression",
    })
}

/// 无解回退 (近似, 非 SPCC): 检测星孔径色比中位中性化。
/// 只在 plate solving 失败时用, 标签明确标注, 不冒充 SPCC。
/// 堆栈通路配置 (spec spcc=1 + spcc_catalog/hint 时由 job 层填)。
#[derive(Debug, Clone)]
pub struct SpccCfg {
    pub catalog_path: String,
    pub hint_ra: f64,
    pub hint_dec: f64,
    pub radius_deg: f64,
    pub g_max: f32,
}

/// 线性三平面 -> 检测 -> hinted 解算 -> 测光回归。任一步失败返回 None,
/// 调用方回退近似星色并标注 (不冒充 SPCC)。full_scale: 平面饱和值
/// (lin16=65535, 引擎 float 平面 lin16=v*4096 故 ≈16)。
pub fn calibrate_image(
    planes: &[&[f32]; 3],
    w: i32,
    h: i32,
    cone: &[CatStar],
    cfg: &SpccCfg,
    full_scale: f64,
) -> Option<(Wcs, SpccResult)> {
    let n = (w as usize) * (h as usize);
    let lum: Vec<f32> = (0..n).map(|i| planes[0][i] + planes[1][i] + planes[2][i]).collect();
    let det_res = crate::detector::detect(&lum, w, h, crate::detector::DEFAULT_THRESHOLD_COEFF);
    let det = det_points_for_solve(planes, &lum, w, h, &det_res.stars, full_scale);
    let attempt = |pts: &[(f64, f64)]| -> Option<(Wcs, SpccResult)> {
        let wcs = solve_hinted(pts, cone, cfg.hint_ra, cfg.hint_dec, w, h)?;
        let res = calibrate(planes, w, h, &wcs, cone, full_scale, cfg.g_max)?;
        Some((wcs, res))
    };
    if let Some(r) = attempt(&det) {
        return Some(r);
    }
    // 饱和剔除+质心精修是解算优化, 不得把可解场变无解: M42 全
    // 堆栈实测 (v68.34) 过滤后解算/回归失败转近似, 而未过滤
    // peak 序检测点 (job=spcc 同口径) 在同平面降采样上可解
    // (内点 246)。失败时以原始检测点重试一次再判无解。
    let mut raw: Vec<&crate::detector::Star> = det_res.stars.iter().collect();
    raw.sort_by(|a, b| b.peak.partial_cmp(&a.peak).unwrap_or(std::cmp::Ordering::Equal));
    let raw_pts: Vec<(f64, f64)> = raw.iter().map(|s| (s.x as f64, s.y as f64)).collect();
    if std::env::var("SF_DEBUG").is_ok() {
        eprintln!("[spcc] filtered det {} solve/calibrate failed, retry raw {} pts",
                  det.len(), raw_pts.len());
    }
    attempt(&raw_pts)
}

/// 解算用检测点: 剔除任一通道核心饱和的星 (饱和平台质心偏移且
/// 按 peak 排序恰排最前, 污染 quad 投票), 其余做高斯质心精修
/// (移动 >1.5px 保留原值), 按未饱和 peak 降序。注意 lum=R+G+B,
/// 饱和判据须逐平面看核心像素, 不能拿 lum peak 比 full_scale。
/// 过滤后不足 8 颗 (solve_hinted 下限) 时回退未过滤精修点,
/// 不因过滤把可解场变无解。测光回归 calibrate() 本已有
/// peak>=0.98*full_scale 孔径饱和过滤, 此处补的是解算输入。
fn det_points_for_solve(
    planes: &[&[f32]; 3],
    lum: &[f32],
    w: i32,
    h: i32,
    stars: &[crate::detector::Star],
    full_scale: f64,
) -> Vec<(f64, f64)> {
    let saturated = |s: &crate::detector::Star| -> bool {
        if !(full_scale > 0.0) {
            return false;
        }
        let cx = s.x.floor() as i32;
        let cy = s.y.floor() as i32;
        for yy in (cy - 1)..=(cy + 1) {
            for xx in (cx - 1)..=(cx + 1) {
                if xx < 0 || yy < 0 || xx >= w || yy >= h {
                    continue;
                }
                let idx = (yy * w + xx) as usize;
                if planes.iter().any(|p| (p[idx] as f64) >= 0.98 * full_scale) {
                    return true;
                }
            }
        }
        false
    };
    let refine = |s: &crate::detector::Star| -> (f64, f64) {
        match crate::detector::refine_centroid(lum, w, h, s.x, s.y, 1.5) {
            Some((rx, ry)) if (rx - s.x).hypot(ry - s.y) <= 1.5 => (rx as f64, ry as f64),
            _ => (s.x as f64, s.y as f64),
        }
    };
    let mut kept: Vec<&crate::detector::Star> =
        stars.iter().filter(|s| !saturated(s)).collect();
    if kept.len() < 8 {
        kept = stars.iter().collect();
    }
    kept.sort_by(|a, b| b.peak.partial_cmp(&a.peak).unwrap_or(std::cmp::Ordering::Equal));
    kept.iter().map(|s| refine(s)).collect()
}

pub fn approx_starcolor(
    planes: &[&[f32]; 3],
    w: i32,
    h: i32,
    det: &[(f64, f64)],
    full_scale: f64,
) -> Option<SpccResult> {
    let (mut lr, mut lb) = (Vec::new(), Vec::new());
    for &(x, y) in det.iter().take(300) {
        if let Some((flux, peak)) = aperture_flux(planes, w, h, x, y) {
            if peak >= 0.98 * full_scale || flux.iter().any(|f| *f <= 0.0) {
                continue;
            }
            let (r, b) = ((flux[0] / flux[1]).ln(), (flux[2] / flux[1]).ln());
            if r.abs() < 1.5 && b.abs() < 1.5 {
                lr.push(r);
                lb.push(b);
            }
        }
    }
    if lr.len() < 20 {
        return None;
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        v[v.len() / 2]
    };
    let (mr, mb) = (median(&mut lr.clone()), median(&mut lb.clone()));
    Some(SpccResult {
        gains: [(-mr).exp(), 1.0, (-mb).exp()],
        n_stars: lr.len(),
        coef_r: [mr, 0.0],
        coef_b: [mb, 0.0],
        sigma_r: 0.0,
        sigma_b: 0.0,
        label: "approx-starcolor-not-spcc",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 确定性伪随机
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as f64) / (1u64 << 31) as f64
        }
    }

    fn synth_catalog(n: usize, ra0: f64, dec0: f64, radius: f64) -> Vec<CatStar> {
        let mut rng = Rng(42);
        let mut v: Vec<CatStar> = (0..n)
            .map(|i| {
                let (xi, eta) = ((rng.next() * 2.0 - 1.0) * radius, (rng.next() * 2.0 - 1.0) * radius);
                let (ra, dec) = tangent_inv(xi, eta, ra0, dec0);
                CatStar {
                    ra,
                    dec,
                    g: 8.0 + 6.0 * (i as f32 / n as f32),
                    bp_rp: (rng.next() * 2.5 - 0.2) as f32,
                }
            })
            .collect();
        v.sort_by(|a, b| a.g.partial_cmp(&b.g).unwrap());
        v
    }

    #[test]
    fn pack_roundtrip() {
        let cat = synth_catalog(500, 83.8, -5.4, 3.0);
        let bytes = pack_catalog(&cat, 14.0);
        assert_eq!(&bytes[0..8], PACK_MAGIC_V2);
        assert_eq!(bytes.len(), 32 + ((bytes.len() - 32 - 500 * 8) / 16) * 16 + 500 * 8);
        let back = unpack_catalog(&bytes).unwrap();
        assert_eq!(back.stars.len(), 500);
        assert_eq!(back.data_release, PACK_DATA_RELEASE);
        assert!(back.crc32.is_some());
        // CRC: 篡改任一记录字节必须拒读
        let mut bad = bytes.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        assert!(unpack_catalog(&bad).is_err());
        // 位置量化误差 < 1"
        for s in &cat[..50] {
            let found = back.stars.iter().any(|t| {
                (t.ra - s.ra).abs() * 3600.0 * s.dec.to_radians().cos() < 1.0
                    && (t.dec - s.dec).abs() * 3600.0 < 1.0
                    && (t.g - s.g).abs() < 0.01
            });
            assert!(found, "star lost in pack roundtrip");
        }
        // 格级锥提取与全量锥一致
        let (cone, rel, crc) = cone_from_pack(&bytes, 83.8, -5.4, 2.0, 25000).unwrap();
        assert_eq!(rel, PACK_DATA_RELEASE);
        assert!(crc.is_some());
        assert_eq!(cone.len(), back.cone(83.8, -5.4, 2.0, 25000).len());
        assert!(unpack_catalog(b"garbage").is_err());
        assert!(unpack_catalog(&bytes[..30]).is_err());
    }

    #[test]
    fn solve_synthetic_field() {
        // 真值: 中心 (83.9,-5.3), 2.0"/px, 旋转 30°, parity +1, 4000x3000
        let (ra0, dec0) = (83.822, -5.391);
        let cat = synth_catalog(1500, ra0, dec0, 2.2);
        let scale = 3600.0 / 2.0; // px/deg
        let th = 30.0f64.to_radians();
        let m = [
            scale * th.cos(),
            -scale * th.sin(),
            2000.0,
            scale * th.sin(),
            scale * th.cos(),
            1500.0,
        ];
        let mut rng = Rng(7);
        let mut det: Vec<(f64, f64)> = Vec::new();
        for s in &cat {
            let (xi, eta) = tangent_xy(s.ra, s.dec, ra0, dec0);
            // 中心偏移: 真中心相对 hint 的切平面坐标
            let (cxi, ceta) = tangent_xy(83.9, -5.3, ra0, dec0);
            let p = apply(&m, (xi - cxi, eta - ceta));
            if p.0 > 10.0 && p.0 < 3990.0 && p.1 > 10.0 && p.1 < 2990.0 {
                det.push((p.0 + (rng.next() - 0.5) * 0.6, p.1 + (rng.next() - 0.5) * 0.6));
            }
            if det.len() >= 400 {
                break;
            }
        }
        let wcs = solve_hinted(&det, &cat, ra0, dec0, 4000, 3000).expect("should solve");
        assert!((wcs.ra - 83.9).abs() < 0.02, "ra {}", wcs.ra);
        assert!((wcs.dec - (-5.3)).abs() < 0.02, "dec {}", wcs.dec);
        assert!((wcs.arcsec_px - 2.0).abs() < 0.02, "scale {}", wcs.arcsec_px);
        assert!(wcs.inliers >= 100);
        assert!(wcs.resid_med_px < 1.0);
    }

    #[test]
    fn solve_rejects_random() {
        let cat = synth_catalog(800, 83.822, -5.391, 2.2);
        let mut rng = Rng(99);
        let det: Vec<(f64, f64)> = (0..200)
            .map(|_| (rng.next() * 4000.0, rng.next() * 3000.0))
            .collect();
        assert!(solve_hinted(&det, &cat, 83.822, -5.391, 4000, 3000).is_none());
    }

    #[test]
    fn regression_recovers_gains() {
        // 合成平面: 星表星按已知 WCS 投影, 流量比由 bp_rp 线性模型生成
        let (ra0, dec0) = (56.75, 24.117);
        let cat = synth_catalog(600, ra0, dec0, 1.6);
        let (w, h) = (3000i32, 2000i32);
        let scale = 3600.0 / 3.0;
        let wcs = Wcs {
            ra: ra0,
            dec: dec0,
            arcsec_px: 3.0,
            rot_deg: 0.0,
            parity: 1,
            affine: [scale, 0.0, w as f64 / 2.0, 0.0, scale, h as f64 / 2.0],
            hint_ra: ra0,
            hint_dec: dec0,
            inliers: 100,
            resid_med_px: 0.5,
            resid_p90_px: 0.9,
        };
        // 真模型: log(R/G)=-0.2+0.3*bp, log(B/G)=0.3-0.6*bp
        let mut planes = [vec![100.0f32; (w * h) as usize], vec![100.0f32; (w * h) as usize], vec![100.0f32; (w * h) as usize]];
        for s in &cat {
            let (x, y) = wcs.project(s.ra, s.dec);
            let (xi, yi) = (x.round() as i32, y.round() as i32);
            if xi < 20 || yi < 20 || xi >= w - 20 || yi >= h - 20 {
                continue;
            }
            let fg = 20000.0 * 10f64.powf(-0.4 * (s.g as f64 - 10.0));
            let fr = fg * (-0.2 + 0.3 * s.bp_rp as f64).exp();
            let fb = fg * (0.3 - 0.6 * s.bp_rp as f64).exp();
            for (c, f) in [fr, fg, fb].iter().enumerate() {
                for dy in -3..=3i32 {
                    for dx in -3..=3i32 {
                        let g = (-((dx * dx + dy * dy) as f64) / 4.0).exp();
                        planes[c][((yi + dy) * w + xi + dx) as usize] += (f * g / 12.0) as f32;
                    }
                }
            }
        }
        let refs: [&[f32]; 3] = [&planes[0], &planes[1], &planes[2]];
        let res = calibrate(&refs, w, h, &wcs, &cat, 65535.0, 14.0).expect("calibrate");
        assert_eq!(res.label, "gaia-bprp-regression");
        assert!(res.n_stars >= 50, "n={}", res.n_stars);
        let expect_r = (0.2 - 0.3 * REF_BP_RP).exp();
        let expect_b = (-0.3 + 0.6 * REF_BP_RP).exp();
        assert!((res.gains[0] / expect_r - 1.0).abs() < 0.05, "gainR {} vs {}", res.gains[0], expect_r);
        assert!((res.gains[2] / expect_b - 1.0).abs() < 0.05, "gainB {} vs {}", res.gains[2], expect_b);
    }

    #[test]
    fn approx_fallback_is_labeled() {
        let (w, h) = (800i32, 600i32);
        let mut planes = [vec![50.0f32; (w * h) as usize], vec![50.0f32; (w * h) as usize], vec![50.0f32; (w * h) as usize]];
        let mut det = Vec::new();
        let mut rng = Rng(3);
        for _ in 0..60 {
            let (x, y) = (60.0 + rng.next() * 680.0, 60.0 + rng.next() * 480.0);
            det.push((x, y));
            // R/G=1.4, B/G=0.8 的星
            for (c, f) in [14000.0f64, 10000.0, 8000.0].iter().enumerate() {
                for dy in -3..=3i32 {
                    for dx in -3..=3i32 {
                        let g = (-((dx * dx + dy * dy) as f64) / 4.0).exp();
                        planes[c][(((y.round() as i32 + dy) * w) + x.round() as i32 + dx) as usize] +=
                            (f * g / 12.0) as f32;
                    }
                }
            }
        }
        let refs: [&[f32]; 3] = [&planes[0], &planes[1], &planes[2]];
        let res = approx_starcolor(&refs, w, h, &det, 65535.0).expect("approx");
        assert_eq!(res.label, "approx-starcolor-not-spcc");
        assert!((res.gains[0] - 1.0 / 1.4).abs() < 0.05);
        assert!((res.gains[2] - 1.0 / 0.8).abs() < 0.05);
    }

    #[test]
    fn det_points_drop_saturated_and_refine_centroid() {
        let (w, h) = (200i32, 200i32);
        let n = (w * h) as usize;
        let mut planes_v = [vec![0.01f32; n], vec![0.01f32; n], vec![0.01f32; n]];
        let mut stars = Vec::new();
        // 10 颗未饱和星 (峰 0.5) + 1 颗饱和星 (核心 1.0, peak 最高)
        for k in 0..10 {
            let (cx, cy) = (30 + (k % 5) * 35, 40 + (k / 5) * 80);
            for c in 0..3 {
                for dy in -4..=4 { for dx in -4..=4 {
                    let d2 = (dx * dx + dy * dy) as f32;
                    planes_v[c][((cy + dy) * w + cx + dx) as usize] += 0.16 * (-d2 / 4.5).exp();
                }}
            }
            stars.push(crate::detector::Star { x: cx as f32 + 0.9, y: cy as f32 + 0.5, value: 10.0, peak: 0.5, area: 20 });
        }
        for c in 0..3 {
            for dy in -3..=3 { for dx in -3..=3 {
                planes_v[c][((170 + dy) * w + 170 + dx) as usize] = 1.0;
            }}
        }
        stars.push(crate::detector::Star { x: 170.5, y: 170.5, value: 99.0, peak: 3.0, area: 49 });
        let lum: Vec<f32> = (0..n).map(|i| planes_v[0][i] + planes_v[1][i] + planes_v[2][i]).collect();
        let planes: [&[f32]; 3] = [&planes_v[0], &planes_v[1], &planes_v[2]];
        let det = det_points_for_solve(&planes, &lum, w, h, &stars, 1.0);
        assert_eq!(det.len(), 10, "饱和星应被剔除: {det:?}");
        assert!(det.iter().all(|&(x, y)| (x - 170.5).abs() > 5.0 || (y - 170.5).abs() > 5.0));
        // 精修把 +0.9px 偏移拉回真中心附近
        assert!((det[0].0 - 30.5).abs() < 0.5, "refined x={}", det[0].0);
    }
}
