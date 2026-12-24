//! 代理图与星点筛选 (检测输入)。

use super::*;

// ================= 代理图 (检测输入) =================

pub struct Proxy {
    pub gray: Vec<f32>,
    /// 代理像素有效性 (至少一个有效源样本贡献); 供检测后质量测量排除缺失区域。
    pub valid_mask: Vec<u8>,
    /// 未做背景曝光归一化/伽马的线性亮度代理，用于真实光度测量。
    pub linear_gray: Option<Vec<f32>>,
    /// 原始线性 RGB 是否接近剪切的紧凑掩码 (1 byte/pixel)，仅曝光匹配开启时创建。
    pub linear_saturated: Option<Vec<u8>>,
    pub pw: i32,
    pub ph: i32,
    pub kx: f64,
    pub ky: f64,
    pub expo: f64,
    /// v3.1.4: 低频色度面 (R−G, B−G), 全分辨率 16px 一格的加权均值;
    /// cgw×cgh 格, ccell 为格边长 (全分辨率 px)。供逐帧色度归一化。
    pub chroma: Option<[Vec<f32>; 2]>,
    pub cgw: i32,
    pub cgh: i32,
    pub ccell: f64,
    /// 帧质量: QG_X×QG_Y 格每通道线性背景中位数 (quality::QG_*), 取走后为空。
    pub cells: Vec<[f32; 3]>,
}

pub struct ProxyBuilder {
    pub(super) w: i32,
    pub(super) h: i32,
    pub(super) pw: i32,
    pub(super) ph: i32,
    pub(super) acc_r: Vec<f32>,
    pub(super) acc_g: Vec<f32>,
    pub(super) acc_b: Vec<f32>,
    pub(super) acc_w: Vec<f32>,
    pub(super) col_ox0: Vec<i32>,
    pub(super) col_ox1: Vec<i32>,
    pub(super) col_wx0: Vec<f32>,
    pub(super) col_wx1: Vec<f32>,
    pub(super) photometry: bool,
}

impl ProxyBuilder {
    pub fn new(w: i32, h: i32, photometry: bool) -> ProxyBuilder {
        let scale = (2048.0 / w as f64).min(2048.0 / h as f64).min(1.0);
        let pw = ((w as f64 * scale).round() as i32).max(8);
        let ph = ((h as f64 * scale).round() as i32).max(8);
        let np = (pw * ph) as usize;
        let mut col_ox0 = vec![0i32; w as usize];
        let mut col_ox1 = vec![0i32; w as usize];
        let mut col_wx0 = vec![0f32; w as usize];
        let mut col_wx1 = vec![0f32; w as usize];
        for sx in 0..w as usize {
            let a = sx as f64 * pw as f64 / w as f64;
            let b = (sx + 1) as f64 * pw as f64 / w as f64;
            let o0 = a.floor() as i32;
            let mut o1 = b.ceil() as i32 - 1;
            if o1 < o0 {
                o1 = o0;
            }
            col_ox0[sx] = o0;
            col_ox1[sx] = o1;
            col_wx0[sx] = (b.min((o0 + 1) as f64 * w as f64 / pw as f64) - a) as f32;
            col_wx1[sx] = if o1 > o0 {
                (b - a.max(o1 as f64 * w as f64 / pw as f64)) as f32
            } else {
                0.0
            };
        }
        ProxyBuilder {
            w,
            h,
            pw,
            ph,
            acc_r: vec![0f32; np],
            acc_g: vec![0f32; np],
            acc_b: vec![0f32; np],
            acc_w: vec![0f32; np],
            col_ox0,
            col_ox1,
            col_wx0,
            col_wx1,
            photometry,
        }
    }

    pub fn add_band(&mut self, r: &[f32], g: &[f32], b: &[f32], y0: i32, y1: i32) {
        self.add_band_masked(r, g, b, None, y0, y1);
    }

    /// Add a source band while excluding pixels marked invalid by the decoder.
    pub fn add_band_masked(&mut self, r: &[f32], g: &[f32], b: &[f32], valid: Option<&[u8]>, y0: i32, y1: i32) {
        let (w, h, ph) = (self.w, self.h, self.ph);
        for sy in y0..y1 {
            let a = sy as f64 * ph as f64 / h as f64;
            let bb = (sy + 1) as f64 * ph as f64 / h as f64;
            let oy0 = a.floor() as i32;
            let mut oy1 = bb.ceil() as i32 - 1;
            if oy1 < oy0 {
                oy1 = oy0;
            }
            let wy0 = (bb.min((oy0 + 1) as f64 * h as f64 / ph as f64) - a) as f32;
            let wy1 = if oy1 > oy0 {
                (bb - a.max(oy1 as f64 * h as f64 / ph as f64)) as f32
            } else {
                0.0
            };
            let sbase = ((sy - y0) * w) as usize;
            for sx in 0..w as usize {
                let ox0 = self.col_ox0[sx];
                let ox1 = self.col_ox1[sx];
                let wx0 = self.col_wx0[sx];
                let wx1 = self.col_wx1[sx];
                let si = sbase + sx;
                if valid.map_or(false, |mask| mask.get(si).copied().unwrap_or(0) == 0) {
                    continue;
                }
                let (rv, gv, bv) = (r[si], g[si], b[si]);
                self.accum(oy0, ox0, wy0 * wx0, rv, gv, bv);
                if ox1 != ox0 {
                    self.accum(oy0, ox1, wy0 * wx1, rv, gv, bv);
                }
                if oy1 != oy0 {
                    self.accum(oy1, ox0, wy1 * wx0, rv, gv, bv);
                    if ox1 != ox0 {
                        self.accum(oy1, ox1, wy1 * wx1, rv, gv, bv);
                    }
                }
            }
        }
    }

    pub(super) fn accum(&mut self, oy: i32, ox: i32, wgt: f32, r: f32, g: f32, b: f32) {
        // A FITS BLANK/NaN sample must not poison proxy sums or the
        // background/quality statistics derived from them. Invalid proxy
        // cells retain zero accumulated weight and are ignored downstream.
        if !wgt.is_finite() || wgt <= 0.0
            || !r.is_finite() || !g.is_finite() || !b.is_finite()
        {
            return;
        }
        let j = (oy * self.pw + ox) as usize;
        self.acc_r[j] += wgt * r;
        self.acc_g[j] += wgt * g;
        self.acc_b[j] += wgt * b;
        self.acc_w[j] += wgt;
    }

    pub fn finish(self) -> Proxy {
        let np = (self.pw * self.ph) as usize;
        let mut lum_samp = vec![0f32; (np / 61).max(1)];
        let mut si = 0usize;
        let mut j = 0usize;
        while j < np && si < lum_samp.len() {
            let inv = if self.acc_w[j] > 0.0 { 1.0 / self.acc_w[j] } else { 0.0 };
            lum_samp[si] = 0.2126 * self.acc_r[j] * inv + 0.7152 * self.acc_g[j] * inv
                + 0.0722 * self.acc_b[j] * inv;
            si += 1;
            j += 61;
        }
        let mut sorted = lum_samp[..si].to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let mut bg_lum = if si > 0 { sorted[si / 2] as f64 } else { 0.015 };
        if bg_lum <= 1e-6 {
            bg_lum = 0.015;
        }
        let expo = 0.01694 / bg_lum;
        let mut gray = vec![0f32; np];
        let valid_mask: Vec<u8> = self.acc_w.iter().map(|&w| if w.is_finite() && w > 0.0 { 1 } else { 0 }).collect();
        let mut linear_gray = if self.photometry { Some(vec![0f32; np]) } else { None };
        let mut linear_saturated = if self.photometry { Some(vec![0u8; np]) } else { None };
        for j in 0..np {
            let inv = if self.acc_w[j] > 0.0 { 1.0 / self.acc_w[j] } else { 0.0 };
            let lr = self.acc_r[j] * inv;
            let lg = self.acc_g[j] * inv;
            let lb = self.acc_b[j] * inv;
            if let Some(v) = linear_gray.as_mut() {
                v[j] = (0.2126 * lr + 0.7152 * lg + 0.0722 * lb).max(0.0);
            }
            if let Some(v) = linear_saturated.as_mut() {
                v[j] = if lr.max(lg).max(lb) >= 0.995 { 1 } else { 0 };
            }
            let r = ((lr as f64) * expo).max(0.0).powf(1.0 / 2.2);
            let g = ((lg as f64) * expo).max(0.0).powf(1.0 / 2.2);
            let b = ((lb as f64) * expo).max(0.0).powf(1.0 / 2.2);
            let v = 255.0 * (0.299 * r + 0.587 * g + 0.114 * b);
            gray[j] = if v < 0.0 {
                0.0
            } else if v > 255.0 {
                255.0
            } else {
                v as f32
            };
        }
        // v3.1.4: 低频色度面 — 全分辨率 16px 一格, 格内线性均值的
        // (R−G, B−G)。acc_* 为加权和, 格均值 = Σacc / Σacc_w。
        let kx = self.w as f64 / self.pw as f64;
        let ky = self.h as f64 / self.ph as f64;
        let cpx = ((16.0 / kx).round() as i32).max(1);
        let cpy = ((16.0 / ky).round() as i32).max(1);
        let cgw = (self.pw + cpx - 1) / cpx;
        let cgh = (self.ph + cpy - 1) / cpy;
        let mut cg0 = vec![0f32; (cgw * cgh) as usize];
        let mut cg1 = vec![0f32; (cgw * cgh) as usize];
        for by in 0..cgh {
            for bx in 0..cgw {
                let (mut sr, mut sg, mut sb, mut sw) = (0f64, 0f64, 0f64, 0f64);
                for yy in (by * cpy)..((by + 1) * cpy).min(self.ph) {
                    for xx in (bx * cpx)..((bx + 1) * cpx).min(self.pw) {
                        let j = (yy * self.pw + xx) as usize;
                        sr += self.acc_r[j] as f64;
                        sg += self.acc_g[j] as f64;
                        sb += self.acc_b[j] as f64;
                        sw += self.acc_w[j] as f64;
                    }
                }
                if sw > 0.0 {
                    let i = (by * cgw + bx) as usize;
                    cg0[i] = ((sr - sg) / sw) as f32;
                    cg1[i] = ((sb - sg) / sw) as f32;
                }
            }
        }
        // 帧质量: 格背景中位数 (x/y 步长 2 抽样, 抗星点)
        let mut cells = vec![[0f32; 3]; (quality::QG_X * quality::QG_Y) as usize];
        {
            let mut buf: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for gy in 0..quality::QG_Y {
                for gx in 0..quality::QG_X {
                    let x0 = gx * self.pw / quality::QG_X;
                    let x1 = (gx + 1) * self.pw / quality::QG_X;
                    let y0 = gy * self.ph / quality::QG_Y;
                    let y1 = (gy + 1) * self.ph / quality::QG_Y;
                    for b in buf.iter_mut() {
                        b.clear();
                    }
                    let mut yy = y0;
                    while yy < y1 {
                        let mut xx = x0;
                        while xx < x1 {
                            let j = (yy * self.pw + xx) as usize;
                            if self.acc_w[j] > 0.0 {
                                let inv = 1.0 / self.acc_w[j];
                                buf[0].push(self.acc_r[j] * inv);
                                buf[1].push(self.acc_g[j] * inv);
                                buf[2].push(self.acc_b[j] * inv);
                            }
                            xx += 2;
                        }
                        yy += 2;
                    }
                    let k = (gy * quality::QG_X + gx) as usize;
                    for c in 0..3 {
                        if !buf[c].is_empty() {
                            let mid = buf[c].len() / 2;
                            buf[c].select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
                            cells[k][c] = buf[c][mid];
                        }
                    }
                }
            }
        }
        Proxy {
            gray,
            valid_mask,
            linear_gray,
            linear_saturated,
            pw: self.pw,
            ph: self.ph,
            kx,
            ky,
            expo,
            chroma: Some([cg0, cg1]),
            cgw,
            cgh,
            ccell: cpx as f64 * kx,
            cells,
        }
    }
}

pub fn scale_stars(input: &[Star], kx: f64, ky: f64) -> Vec<Star> {
    let ka = kx * ky;
    input
        .iter()
        .map(|s| Star {
            x: (s.x as f64 * kx) as f32,
            y: (s.y as f64 * ky) as f32,
            value: (s.value as f64 * ka) as f32,
            peak: s.peak,
            area: ((s.area as f64 * ka).round() as i32).max(1),
        })
        .collect()
}

pub fn filter_sky_stars(stars: &[Star], model: &Model, margin: f32) -> Vec<Star> {
    stars
        .iter()
        .filter(|s| model.is_sky_star(s.x, s.y, margin))
        .cloned()
        .collect()
}

/// 对齐星表天空过滤 (含参考帧 i==0): 过滤后星数 >=20 才采用,
/// 否则保留原表 (模型不可靠时不把对齐饿死)。地面亮灯/建筑灯
/// 不再挤占参考帧 NOBJS 最亮配对槽位。
pub fn sky_filtered_or(stars: &[Star], model: &Model) -> Vec<Star> {
    let f = filter_sky_stars(stars, model, 30.0);
    if f.len() >= 20 { f } else { stars.to_vec() }
}
