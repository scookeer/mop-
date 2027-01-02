//! 窄带 SHO/HOO 合成 + 彗星双栈合成 (第三梯队第 11 项 MVP)。
//!
//! 本模块只做平面级数学, 不碰对齐/累积: 各通道主图与双栈主图由
//! job 层复用既有 `linear::stack` 产出 (lin16 线性快照), 这里负责
//! 背景估计、通道间平移配准、连续谱相减、通道映射、蒙版内替换
//! 合成、彗核自动定位与显示拉伸。默认不被任何既有路径调用,
//! 既有产物逐字节不变。
//!
//! 两条硬结论 (tier3-eval 原型, 合成数据):
//! - 连续谱相减会把星一并减掉; 没有宽带星层回填时星色/星点不恢复,
//!   MVP 明说此限制, 不冒充完整 SHO 后期。
//! - 彗星双栈合成必须用蒙版内替换/羽化, 不能相加: 相加把星空栈里
//!   残留的彗星涂抹重复计入, 原型过曝 28%。

/// 单通道线性平面 (行主序, 长度 w*h)。
#[derive(Clone)]
pub struct Plane {
    pub w: i32,
    pub h: i32,
    pub v: Vec<f32>,
}

impl Plane {
    pub fn new(w: i32, h: i32, v: Vec<f32>) -> Result<Plane, String> {
        if w <= 0 || h <= 0 || v.len() != (w as usize) * (h as usize) {
            return Err(format!("平面尺寸无效: {}x{} len={}", w, h, v.len()));
        }
        Ok(Plane { w, h, v })
    }
    pub fn zeros(w: i32, h: i32) -> Plane {
        Plane { w, h, v: vec![0.0; (w as usize) * (h as usize)] }
    }
    fn check_same(&self, o: &Plane) -> Result<(), String> {
        if self.w != o.w || self.h != o.h {
            return Err(format!(
                "平面尺寸不一致: {}x{} vs {}x{}",
                self.w, self.h, o.w, o.h
            ));
        }
        Ok(())
    }
}

/// 鲁棒背景统计: 中位 + MAD σ (抽样至多约 200k 点, 确定性步长)。
pub fn bg_stats(p: &Plane) -> (f32, f32) {
    let n = p.v.len();
    let step = (n / 200_000).max(1);
    let mut s: Vec<f32> = p.v.iter().step_by(step).cloned().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return (0.0, 0.0);
    }
    s.sort_by(|a, b| a.total_cmp(b));
    let med = s[s.len() / 2];
    let mut dev: Vec<f32> = s.iter().map(|x| (x - med).abs()).collect();
    dev.sort_by(|a, b| a.total_cmp(b));
    let mut sigma = 1.4826 * dev[dev.len() / 2];
    if sigma <= 0.0 {
        // MAD=0: 无噪声合成平面或 lin16 背景大面积同值量化。
        // 回退样本标准差, 否则配准/定位会因 σ=0 早退误判。
        let mean = s.iter().sum::<f32>() / s.len() as f32;
        let var = s.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / s.len() as f32;
        sigma = var.sqrt();
    }
    (med, sigma)
}

/// 分位数 (抽样, q in 0..=1)。
pub fn percentile(p: &Plane, q: f32) -> f32 {
    let n = p.v.len();
    let step = (n / 200_000).max(1);
    let mut s: Vec<f32> = p.v.iter().step_by(step).cloned().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(|a, b| a.total_cmp(b));
    let idx = ((s.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
    s[idx]
}

/// 双线性采样, 界外返回 fill。
pub fn sample(p: &Plane, x: f32, y: f32, fill: f32) -> f32 {
    if x < 0.0 || y < 0.0 || x > (p.w - 1) as f32 || y > (p.h - 1) as f32 {
        return fill;
    }
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let x1 = (x0 + 1).min(p.w - 1);
    let y1 = (y0 + 1).min(p.h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let w = p.w as usize;
    let a = p.v[y0 as usize * w + x0 as usize];
    let b = p.v[y0 as usize * w + x1 as usize];
    let c = p.v[y1 as usize * w + x0 as usize];
    let d = p.v[y1 as usize * w + x1 as usize];
    (a * (1.0 - fx) + b * fx) * (1.0 - fy) + (c * (1.0 - fx) + d * fx) * fy
}

/// 整平面平移: out(x,y) = p(x-dx, y-dy) (内容向 +dx/+dy 移动),
/// 界外填 fill (通常为背景中位, 避免黑边参与后续统计)。
pub fn shift_plane(p: &Plane, dx: f32, dy: f32, fill: f32) -> Plane {
    let mut out = Plane::zeros(p.w, p.h);
    for y in 0..p.h {
        for x in 0..p.w {
            out.v[(y * p.w + x) as usize] = sample(p, x as f32 - dx, y as f32 - dy, fill);
        }
    }
    out
}

/// 盒式降采样到长边约 target (配准/定位用), 返回 (平面, 缩放比 原/小)。
fn downsample(p: &Plane, target: i32) -> (Plane, f32) {
    let long = p.w.max(p.h);
    if long <= target {
        return (p.clone(), 1.0);
    }
    let f = (long as f32 / target as f32).ceil() as i32;
    let ow = (p.w + f - 1) / f;
    let oh = (p.h + f - 1) / f;
    let mut out = Plane::zeros(ow, oh);
    for oy in 0..oh {
        for ox in 0..ow {
            let mut sum = 0.0f32;
            let mut cnt = 0.0f32;
            for yy in (oy * f)..((oy + 1) * f).min(p.h) {
                for xx in (ox * f)..((ox + 1) * f).min(p.w) {
                    sum += p.v[(yy * p.w + xx) as usize];
                    cnt += 1.0;
                }
            }
            out.v[(oy * ow + ox) as usize] = sum / cnt.max(1.0);
        }
    }
    (out, f as f32)
}

/// 平移配准结果: 把 mov 平移 (dx,dy) 后与 ref 对齐; corr 为峰值
/// 归一化相关 (0..1 量级), 低于门槛时调用方应放弃平移并告警。
pub struct ShiftEst {
    pub dx: f32,
    pub dy: f32,
    pub corr: f32,
}

/// 通道主图间平移配准: 降采样后归一化互相关整数搜索 + 抛物线亚像素
/// 精修。只做平移 (同相机同焦距的通道组假设); 旋转/尺度差不在 MVP。
/// max_shift 为原图坐标下的搜索半径 (px)。
pub fn register_translation(refp: &Plane, mov: &Plane, max_shift: f32) -> Result<ShiftEst, String> {
    refp.check_same(mov)?;
    let (r, fr) = downsample(refp, 512);
    let (m, _) = downsample(mov, 512);
    let (rmed, rsig) = bg_stats(&r);
    let (mmed, msig) = bg_stats(&m);
    if rsig <= 0.0 || msig <= 0.0 {
        return Ok(ShiftEst { dx: 0.0, dy: 0.0, corr: 0.0 });
    }
    // 信号平面: 扣背景、按 σ 归一、软钳制亮星主导 (asinh 压缩)。
    let sig = |p: &Plane, med: f32, s: f32| -> Plane {
        let mut o = Plane::zeros(p.w, p.h);
        for i in 0..p.v.len() {
            o.v[i] = ((p.v[i] - med) / (3.0 * s)).asinh();
        }
        o
    };
    // 高通: 减大半径模糊, 去掉各通道星云形态差异 (SII 星云形心与
    // Ha 环形心不同, 不高通时相关峰被星云形心带偏, 合成实测 S 组
    // 误差 26px), 只留星点做配准。
    let highpass = |p: &Plane| -> Plane {
        let blur = box_blur(p, 8);
        let mut o = Plane::zeros(p.w, p.h);
        for i in 0..p.v.len() {
            o.v[i] = p.v[i] - blur.v[i];
        }
        o
    };
    let rs = highpass(&sig(&r, rmed, rsig));
    let ms = highpass(&sig(&m, mmed, msig));
    let rad = ((max_shift / fr).ceil() as i32).max(1);
    let (w, h) = (rs.w, rs.h);
    // 中央裁剪区参与相关, 避免边缘填充主导。
    let mx = (w / 8).max(rad + 2);
    let my = (h / 8).max(rad + 2);
    let corr_at = |dx: i32, dy: i32| -> f32 {
        let (mut sr, mut sm, mut srr, mut smm, mut srm, mut cnt) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut y = my;
        while y < h - my {
            let mut x = mx;
            while x < w - mx {
                let a = rs.v[(y * w + x) as usize] as f64;
                let b = ms.v[((y - dy) * w + (x - dx)) as usize] as f64;
                sr += a;
                sm += b;
                srr += a * a;
                smm += b * b;
                srm += a * b;
                cnt += 1.0;
                x += 2;
            }
            y += 2;
        }
        if cnt < 100.0 {
            return 0.0;
        }
        let cov = srm / cnt - (sr / cnt) * (sm / cnt);
        let vr = (srr / cnt - (sr / cnt).powi(2)).max(1e-12);
        let vm = (smm / cnt - (sm / cnt).powi(2)).max(1e-12);
        (cov / (vr.sqrt() * vm.sqrt())) as f32
    };
    let (mut best, mut bx, mut by) = (f32::MIN, 0i32, 0i32);
    for dy in -rad..=rad {
        for dx in -rad..=rad {
            let c = corr_at(dx, dy);
            if c > best {
                best = c;
                bx = dx;
                by = dy;
            }
        }
    }
    // 抛物线亚像素精修 (小图坐标)。
    let sub = |cm: f32, c0: f32, cp: f32| -> f32 {
        let den = cm - 2.0 * c0 + cp;
        if den.abs() < 1e-9 {
            0.0
        } else {
            (0.5 * (cm - cp) / den).clamp(-1.0, 1.0)
        }
    };
    let sx = if bx > -rad && bx < rad {
        sub(corr_at(bx - 1, by), best, corr_at(bx + 1, by))
    } else {
        0.0
    };
    let sy = if by > -rad && by < rad {
        sub(corr_at(bx, by - 1), best, corr_at(bx, by + 1))
    } else {
        0.0
    };
    Ok(ShiftEst {
        dx: (bx as f32 + sx) * fr,
        dy: (by as f32 + sy) * fr,
        corr: best,
    })
}

/// SHO/HOO 合成参数。palette 为 3 字母, 依次是 R/G/B 的来源通道
/// ('s'/'h'/'o'), 如 "sho"、"hoo"、"hso"。
pub struct ShoParams {
    pub palette: String,
    pub gains: [f32; 3], // s/h/o 用户增益 (乘在自动归一之后)
    pub auto_gain: bool,
    pub continuum_k: f32, // >0 时每通道减 k*连续谱 (扣背景后)
}

pub struct ShoOut {
    pub rgb: [Plane; 3], // 线性合成 (已扣背景, 可含负值)
    pub bg: [f32; 3],
    pub sigma: [f32; 3],
    pub applied_gain: [f32; 3],
}

/// 通道映射合成。s 可为 None (HOO 档), palette 引用缺失通道时报错
/// 而非静默填零。continuum 为已配准的宽带主图 (可选)。
pub fn sho_compose(
    s: Option<&Plane>,
    h: &Plane,
    o: &Plane,
    continuum: Option<&Plane>,
    par: &ShoParams,
) -> Result<ShoOut, String> {
    h.check_same(o)?;
    if let Some(sp) = s {
        h.check_same(sp)?;
    }
    if let Some(cp) = continuum {
        h.check_same(cp)?;
    }
    let pal: Vec<char> = par.palette.chars().collect();
    if pal.len() != 3 || pal.iter().any(|c| !"sho".contains(*c)) {
        return Err(format!("窄带 palette 无效: {} (应为 sho/hoo/hso 等 3 字母)", par.palette));
    }
    if pal.contains(&'s') && s.is_none() {
        return Err("palette 引用 SII 通道但未提供 S 组帧".into());
    }
    if par.continuum_k > 0.0 && continuum.is_none() {
        return Err("连续谱相减已开启但未提供宽带连续谱组 (frame_c)".into());
    }
    let src: [Option<&Plane>; 3] = [s, Some(h), Some(o)];
    let mut bg = [0.0f32; 3];
    let mut sigma = [0.0f32; 3];
    let mut applied = [0.0f32; 3];
    let mut chan: [Option<Plane>; 3] = [None, None, None];
    // 连续谱扣背景平面 (相减用)。
    let cont_sub: Option<Plane> = continuum.map(|cp| {
        let (med, _) = bg_stats(cp);
        let mut p = cp.clone();
        for v in p.v.iter_mut() {
            *v -= med;
        }
        p
    });
    for i in 0..3 {
        let Some(p) = src[i] else { continue };
        let (med, sig) = bg_stats(p);
        bg[i] = med;
        sigma[i] = sig;
        // 自动归一: 以扣背景后 p99.9 为参考亮度对齐三通道量级,
        // 使 palette 映射不被单通道曝光/透过率差异主导。
        let auto = if par.auto_gain {
            let mut sub = p.clone();
            for v in sub.v.iter_mut() {
                *v -= med;
            }
            let p999 = percentile(&sub, 0.999);
            if p999 > 1e-9 {
                1.0 / p999
            } else {
                1.0
            }
        } else {
            1.0
        };
        let g = auto * par.gains[i];
        applied[i] = g;
        let mut out = Plane::zeros(p.w, p.h);
        for j in 0..p.v.len() {
            let mut v = p.v[j] - med;
            if par.continuum_k > 0.0 {
                if let Some(cs) = &cont_sub {
                    v -= par.continuum_k * cs.v[j];
                }
            }
            out.v[j] = v * g;
        }
        chan[i] = Some(out);
    }
    let idx = |c: char| match c {
        's' => 0,
        'h' => 1,
        _ => 2,
    };
    let mut rgb: [Plane; 3] = [Plane::zeros(h.w, h.h), Plane::zeros(h.w, h.h), Plane::zeros(h.w, h.h)];
    for c in 0..3 {
        let srcp = chan[idx(pal[c])].as_ref().ok_or("palette 通道缺失")?;
        rgb[c] = srcp.clone();
    }
    Ok(ShoOut { rgb, bg, sigma, applied_gain: applied })
}

/// 彗星双栈蒙版内替换合成。star/comet 为同尺寸 RGB 线性平面,
/// (cx,cy) 为参考历元彗核位置, radius 内全替换, feather 羽化过渡。
/// adaptive=true 时蒙版再乘亮度门: 彗星栈不比星空栈亮处淡出,
/// 保护蒙版内锐利星点 (尾部弱信号区)。绝不相加。
pub fn comet_combine(
    star: &[Plane; 3],
    comet: &[Plane; 3],
    cx: f32,
    cy: f32,
    radius: f32,
    feather: f32,
    adaptive: bool,
) -> Result<[Plane; 3], String> {
    for c in 0..3 {
        star[c].check_same(&comet[c])?;
    }
    if radius <= 0.0 || feather < 0.0 {
        return Err("彗星蒙版半径/羽化无效".into());
    }
    let (w, h) = (star[0].w, star[0].h);
    let lum = |rgb: &[Plane; 3], j: usize| 0.299 * rgb[0].v[j] + 0.587 * rgb[1].v[j] + 0.114 * rgb[2].v[j];
    let star_lum = Plane { w, h, v: (0..(w * h) as usize).map(|j| lum(star, j)).collect() };
    let (_, sig) = bg_stats(&star_lum);
    let mut out: [Plane; 3] = [Plane::zeros(w, h), Plane::zeros(w, h), Plane::zeros(w, h)];
    let r_out = radius + feather.max(1.0);
    for y in 0..h {
        for x in 0..w {
            let j = (y * w + x) as usize;
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let mut m = if d <= radius {
                1.0
            } else if d >= r_out {
                0.0
            } else {
                let t = (d - radius) / feather.max(1.0);
                1.0 - t * t * (3.0 - 2.0 * t)
            };
            if adaptive && m > 0.0 {
                let diff = lum(comet, j) - lum(star, j);
                let gate = (diff / (4.0 * sig.max(1e-9))).clamp(0.0, 1.0);
                m *= 0.25 + 0.75 * gate;
            }
            for c in 0..3 {
                out[c].v[j] = star[c].v[j] * (1.0 - m) + comet[c].v[j] * m;
            }
        }
    }
    Ok(out)
}

/// 盒式模糊 (积分图, 半径 r)。
fn box_blur(p: &Plane, r: i32) -> Plane {
    let (w, h) = (p.w as usize, p.h as usize);
    let mut ii = vec![0.0f64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0.0f64;
        for x in 0..w {
            row += p.v[y * w + x] as f64;
            ii[(y + 1) * (w + 1) + x + 1] = ii[y * (w + 1) + x + 1] + row;
        }
    }
    let mut out = Plane::zeros(p.w, p.h);
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let x0 = (x - r).max(0) as usize;
            let y0 = (y - r).max(0) as usize;
            let x1 = ((x + r + 1).min(p.w)) as usize;
            let y1 = ((y + r + 1).min(p.h)) as usize;
            let s = ii[y1 * (w + 1) + x1] - ii[y0 * (w + 1) + x1]
                - ii[y1 * (w + 1) + x0] + ii[y0 * (w + 1) + x0];
            out.v[y as usize * w + x as usize] =
                (s / ((x1 - x0) * (y1 - y0)) as f64) as f32;
        }
    }
    out
}

/// 彗核自动定位: DoG (大半径模糊 - 小半径模糊) 压制锐利星点、
/// 突出弥散彗发, 峰值邻域质心精修。hint=(x,y,r) 限定搜索窗。
/// 返回 (x, y, 置信度=峰值/MADσ)。置信度低时调用方应报错转手动,
/// 不静默采用可疑位置。
pub fn locate_comet(lum: &Plane, hint: Option<(f32, f32, f32)>) -> (f32, f32, f32) {
    let (small, scale) = downsample(lum, 1024);
    // DoG = 小模糊 - 大模糊 (弥散彗发中心为正峰; 符号反过来峰在
    // 彗发外环/亮星晕上, 单测实测误报)。半径 4/12 压 sigma~1.5
    // 的锐星、保留 sigma~5-7 的彗发。
    let b1 = box_blur(&small, 4);
    let b2 = box_blur(&small, 12);
    let mut dog = Plane::zeros(small.w, small.h);
    for j in 0..dog.v.len() {
        dog.v[j] = b1.v[j] - b2.v[j];
    }
    let (_, sig) = bg_stats(&dog);
    let (hx, hy, hr) = match hint {
        Some((x, y, r)) => (x / scale, y / scale, r / scale),
        None => (small.w as f32 / 2.0, small.h as f32 / 2.0, f32::MAX),
    };
    let margin = 12i32;
    let (mut best, mut bx, mut by) = (f32::MIN, 0i32, 0i32);
    for y in margin..(small.h - margin).max(margin + 1) {
        for x in margin..(small.w - margin).max(margin + 1) {
            if ((x as f32 - hx).powi(2) + (y as f32 - hy).powi(2)).sqrt() > hr {
                continue;
            }
            let v = dog.v[(y * small.w + x) as usize];
            if v > best {
                best = v;
                bx = x;
                by = y;
            }
        }
    }
    // 质心精修: 峰值 60% 以上像素加权。
    let thr = best * 0.6;
    let (mut sx, mut sy, mut sw) = (0.0f64, 0.0f64, 0.0f64);
    for y in (by - 8).max(0)..=(by + 8).min(small.h - 1) {
        for x in (bx - 8).max(0)..=(bx + 8).min(small.w - 1) {
            let v = dog.v[(y * small.w + x) as usize];
            if v > thr {
                let wt = (v - thr) as f64;
                sx += x as f64 * wt;
                sy += y as f64 * wt;
                sw += wt;
            }
        }
    }
    let (cx, cy) = if sw > 0.0 {
        ((sx / sw) as f32, (sy / sw) as f32)
    } else {
        (bx as f32, by as f32)
    };
    let conf = if sig > 0.0 { best / sig } else { 0.0 };
    (cx * scale, cy * scale, conf)
}

/// 首末帧差分定位彗核: diff = last - first, 彗核在末帧处为正峰、
/// 首帧处为负峰; 星点只剩帧间漂移的偶极子, 大半径模糊后弱于
/// 弥散彗发。单帧 DoG 定位会被亮星/星团带偏 (合成实测首帧误报
/// 130px 外), 差分法同数据误差约 1px。返回
/// ((首帧 x,y), (末帧 x,y), 置信度); 分离太小 (彗星太慢, 差分
/// 自相消) 或置信度低时调用方回退单帧定位/手动标记。
/// hint=(x,y,r) 为全分辨率坐标, 限定两峰搜索窗 (以彗星中点为心)。
pub fn locate_comet_pair(
    first: &Plane,
    last: &Plane,
    hint: Option<(f32, f32, f32)>,
) -> Option<((f32, f32), (f32, f32), f32)> {
    if first.w != last.w || first.h != last.h {
        return None;
    }
    let (f_small, scale) = downsample(first, 1024);
    let (l_small, _) = downsample(last, 1024);
    let mut diff = Plane::zeros(f_small.w, f_small.h);
    for j in 0..diff.v.len() {
        diff.v[j] = l_small.v[j] - f_small.v[j];
    }
    let r = ((f_small.w.max(f_small.h) / 100).max(2)).min(16);
    let blurred = box_blur(&diff, r);
    let (_, sig) = bg_stats(&blurred);
    if sig <= 0.0 {
        return None;
    }
    let (hx, hy, hr) = match hint {
        Some((x, y, rr)) => (x / scale, y / scale, rr / scale),
        None => (f_small.w as f32 / 2.0, f_small.h as f32 / 2.0, f32::MAX),
    };
    let margin = (r + 4).min(f_small.w / 4).min(f_small.h / 4);
    let peak = |want_max: bool| -> (i32, i32, f32) {
        let (mut best, mut bx, mut by) = (if want_max { f32::MIN } else { f32::MAX }, 0i32, 0i32);
        for y in margin..(f_small.h - margin).max(margin + 1) {
            for x in margin..(f_small.w - margin).max(margin + 1) {
                if ((x as f32 - hx).powi(2) + (y as f32 - hy).powi(2)).sqrt() > hr {
                    continue;
                }
                let v = blurred.v[(y * f_small.w + x) as usize];
                if (want_max && v > best) || (!want_max && v < best) {
                    best = v;
                    bx = x;
                    by = y;
                }
            }
        }
        (bx, by, best)
    };
    let centroid = |bx: i32, by: i32, peak_v: f32| -> (f32, f32) {
        let thr = peak_v * 0.6;
        let (mut sx, mut sy, mut sw) = (0.0f64, 0.0f64, 0.0f64);
        let win = r * 2;
        for y in (by - win).max(0)..=(by + win).min(f_small.h - 1) {
            for x in (bx - win).max(0)..=(bx + win).min(f_small.w - 1) {
                let v = blurred.v[(y * f_small.w + x) as usize];
                if (peak_v > 0.0 && v > thr) || (peak_v < 0.0 && v < thr) {
                    let wt = (v - thr).abs() as f64;
                    sx += x as f64 * wt;
                    sy += y as f64 * wt;
                    sw += wt;
                }
            }
        }
        if sw > 0.0 {
            ((sx / sw) as f32, (sy / sw) as f32)
        } else {
            (bx as f32, by as f32)
        }
    };
    let (lx, ly, lpeak) = peak(true);
    let (fx, fy, fpeak) = peak(false);
    if lpeak <= 0.0 || fpeak >= 0.0 {
        return None;
    }
    let conf = lpeak.min(-fpeak) / sig;
    let last_c = centroid(lx, ly, lpeak);
    let first_c = centroid(fx, fy, fpeak);
    let sep = ((last_c.0 - first_c.0).powi(2) + (last_c.1 - first_c.1).powi(2)).sqrt() * scale;
    if sep < 4.0 * scale {
        return None;
    }
    Some((
        (first_c.0 * scale, first_c.1 * scale),
        (last_c.0 * scale, last_c.1 * scale),
        conf,
    ))
}

/// 显示拉伸参数: asinh 软压缩, white 为白点 (线性值), soft 为
/// 暗部线性段尺度。输出 0..1。
pub fn stretch_value(v: f32, white: f32, soft: f32) -> f32 {
    if white <= 0.0 {
        return 0.0;
    }
    let s = soft.max(1e-9);
    ((v.max(0.0) / s).asinh() / (white / s).asinh()).clamp(0.0, 1.0)
}

/// 由 RGB 线性平面估拉伸白点/软尺度: 白点 = 亮度 p99.95,
/// 软尺度 = 3×背景 σ (下限白点/200 防除零)。
pub fn auto_stretch(rgb: &[Plane; 3]) -> (f32, f32) {
    let n = rgb[0].v.len();
    let lum = Plane {
        w: rgb[0].w,
        h: rgb[0].h,
        v: (0..n).map(|j| 0.299 * rgb[0].v[j] + 0.587 * rgb[1].v[j] + 0.114 * rgb[2].v[j]).collect(),
    };
    let (_, sig) = bg_stats(&lum);
    let white = percentile(&lum, 0.9995).max(1e-6);
    let soft = (3.0 * sig).max(white / 200.0).max(1e-9);
    (white, soft)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauss_plane(w: i32, h: i32, cx: f32, cy: f32, sig: f32, amp: f32, bg: f32) -> Plane {
        let mut p = Plane::zeros(w, h);
        for y in 0..h {
            for x in 0..w {
                let d2 = (x as f32 - cx).powi(2) + (y as f32 - cy).powi(2);
                p.v[(y * w + x) as usize] = bg + amp * (-d2 / (2.0 * sig * sig)).exp();
            }
        }
        p
    }

    #[test]
    fn register_recovers_known_shift() {
        // 星场: 多个高斯点; mov 为内容平移 (+7,-4) 的版本。
        let mut refp = Plane::zeros(256, 256);
        for (x, y, a) in [(40.0, 50.0, 1.0), (120.0, 80.0, 0.7), (200.0, 60.0, 0.9),
                          (70.0, 180.0, 0.8), (180.0, 200.0, 1.0), (130.0, 140.0, 0.5)] {
            let g = gauss_plane(256, 256, x, y, 2.0, a, 0.0);
            for j in 0..refp.v.len() {
                refp.v[j] += g.v[j] + 0.01;
            }
        }
        let mov = shift_plane(&refp, 7.0, -4.0, 0.01);
        let est = register_translation(&refp, &mov, 32.0).unwrap();
        // mov 内容偏 (+7,-4), 对齐需平移 (-7,+4)。
        assert!((est.dx + 7.0).abs() < 0.6, "dx={}", est.dx);
        assert!((est.dy - 4.0).abs() < 0.6, "dy={}", est.dy);
        assert!(est.corr > 0.8, "corr={}", est.corr);
    }

    #[test]
    fn sho_mapping_and_continuum() {
        let s = gauss_plane(64, 64, 20.0, 32.0, 6.0, 0.5, 0.02);
        let h = gauss_plane(64, 64, 32.0, 32.0, 6.0, 1.0, 0.02);
        let o = gauss_plane(64, 64, 44.0, 32.0, 6.0, 0.8, 0.02);
        let par = ShoParams { palette: "sho".into(), gains: [1.0; 3], auto_gain: false, continuum_k: 0.0 };
        let out = sho_compose(Some(&s), &h, &o, None, &par).unwrap();
        // R=S 峰在 x=20, G=H 峰在 32, B=O 峰在 44 (扣背景后)。
        let peak_x = |p: &Plane| (0..64).max_by(|&a, &b| {
            p.v[(32 * 64 + a) as usize].total_cmp(&p.v[(32 * 64 + b) as usize])
        }).unwrap();
        assert_eq!(peak_x(&out.rgb[0]), 20);
        assert_eq!(peak_x(&out.rgb[1]), 32);
        assert_eq!(peak_x(&out.rgb[2]), 44);
        // HOO 无 S 组可用; SHO 缺 S 必须报错。
        let hoo = ShoParams { palette: "hoo".into(), gains: [1.0; 3], auto_gain: false, continuum_k: 0.0 };
        assert!(sho_compose(None, &h, &o, None, &hoo).is_ok());
        assert!(sho_compose(None, &h, &o, None, &par).is_err());
        // 连续谱相减: cont 与 H 同形, k=0.5 应把 H 峰砍半。
        let par_c = ShoParams { palette: "hoo".into(), gains: [1.0; 3], auto_gain: false, continuum_k: 0.5 };
        let out_c = sho_compose(None, &h, &o, Some(&h), &par_c).unwrap();
        let peak = out_c.rgb[0].v[(32 * 64 + 32) as usize];
        assert!((peak - 0.5).abs() < 0.05, "peak={}", peak);
        assert!(sho_compose(None, &h, &o, None, &par_c).is_err());
    }

    #[test]
    fn comet_replace_not_add() {
        // 星空栈: 彗星涂抹峰 0.3; 彗星栈: 彗核峰 1.0。替换合成峰
        // 应 ≈1.0, 相加会是 1.3 (原型过曝 28% 的同类错误)。
        let star_c = gauss_plane(128, 128, 64.0, 64.0, 10.0, 0.3, 0.01);
        let comet_c = gauss_plane(128, 128, 64.0, 64.0, 4.0, 1.0, 0.01);
        let star = [star_c.clone(), star_c.clone(), star_c];
        let comet = [comet_c.clone(), comet_c.clone(), comet_c];
        let out = comet_combine(&star, &comet, 64.0, 64.0, 24.0, 12.0, false).unwrap();
        let peak = out[0].v[(64 * 128 + 64) as usize];
        assert!((peak - 1.01).abs() < 0.02, "peak={}", peak);
        // 蒙版外保持星空栈原值。
        let corner = out[0].v[0];
        assert!((corner - star[0].v[0]).abs() < 1e-6);
    }

    #[test]
    fn locate_finds_diffuse_comet_over_stars() {
        let mut lum = gauss_plane(256, 256, 150.0, 90.0, 7.0, 0.6, 0.02);
        for (x, y) in [(30.0, 40.0), (220.0, 200.0), (60.0, 210.0)] {
            let g = gauss_plane(256, 256, x, y, 1.5, 1.5, 0.0);
            for j in 0..lum.v.len() {
                lum.v[j] += g.v[j];
            }
        }
        let (x, y, conf) = locate_comet(&lum, None);
        assert!((x - 150.0).abs() < 3.0 && (y - 90.0).abs() < 3.0, "({}, {})", x, y);
        assert!(conf > 5.0, "conf={}", conf);
    }

    #[test]
    fn locate_pair_finds_moving_comet() {
        // 同一星场 + 彗发从 (80,100) 移到 (140,118); 差分正/负峰
        // 应分别落在末/首位置, 亮星偶极子不抢峰。
        let mk = |cx: f32, cy: f32| -> Plane {
            let mut lum = gauss_plane(256, 256, cx, cy, 6.0, 0.7, 0.02);
            for (x, y) in [(30.0, 40.0), (220.0, 200.0), (60.0, 210.0), (200.0, 60.0)] {
                let g = gauss_plane(256, 256, x, y, 1.5, 1.5, 0.0);
                for j in 0..lum.v.len() {
                    lum.v[j] += g.v[j];
                }
            }
            lum
        };
        let (f, l, conf) = locate_comet_pair(&mk(80.0, 100.0), &mk(140.0, 118.0), None)
            .expect("pair locate should succeed");
        assert!((f.0 - 80.0).abs() < 4.0 && (f.1 - 100.0).abs() < 4.0, "first {:?}", f);
        assert!((l.0 - 140.0).abs() < 4.0 && (l.1 - 118.0).abs() < 4.0, "last {:?}", l);
        assert!(conf > 6.0, "conf={}", conf);
        // 不动: 差分自相消, 应返回 None 而非乱报。
        assert!(locate_comet_pair(&mk(80.0, 100.0), &mk(80.0, 100.0), None).is_none());
    }
}
