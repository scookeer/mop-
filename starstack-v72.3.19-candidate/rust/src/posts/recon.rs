//! 尖峰清理/裁剪重建/星核重建
//! 自原 posts.rs (7372 行) 按职责机械拆分 (审计 Phase3-2 第5项):
//! 内容逐字搬运, 仅文件头 use 与跨文件可见性调整; 公共路径
//! 经 mod.rs 重导出保持 crate::posts::* 不变。

#[allow(unused_imports)]
use super::*;
#[allow(unused_imports)]
use crate::detector::Star;
#[allow(unused_imports)]
use crate::post::*;
#[allow(unused_imports)]
use crate::store::{BandStore, SRes, F32, U8, U32};

/// 修复 #2: 堆栈后第二遍孤立单通道尖峰清理。
/// 判据 (逐像素逐通道): v - med3 > max(K * σ_local, FLOOR), 其中 med3 为
/// 该通道 3×3 中位, σ_local = 1.4826 * MAD3; 且其它两通道的超出
/// (v - med3) 都 < max(K * σ_local_other, FLOOR) + OTHER_TOL (未同步抬升)。
/// protect 平面非 0 的像素跳过 (星点/流星本体); 星点核心因邻居同步抬升、
/// med3 本身高而天然不触发。命中像素替换为 med3。返回替换像素数 (逐通道计)。
#[cfg(test)]
#[allow(clippy::needless_range_loop)]
pub(crate) fn clean_spikes_s_reference(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_protect: i32, // -1 = 无保护平面
    w: i32,
    h: i32,
) -> PRes<i32> {
    // v3 修订设计 (夹具 lin_202.npy 实测驱动): 热像素经去马赛克扩散为
    // 同通道小十字, 3x3 窗 MAD 被污染导致阈值虚高漏检; 改 5x5 中位/
    // MAD (十字约 5-9 个污染值, 25 值中位/MAD 仍稳健), 两遍扫掠 (第
    // 一遍压平最亮中心后, 第二遍收拾暴露出的簇成员与边缘新尖峰)。
    const K: f32 = 5.0;
    const FLOOR: f32 = 0.010;
    const OTHER_TOL: f32 = 0.02;
    const BAND: i32 = 256;
    const HALO: i32 = 2;
    let mut replaced_total = 0i32;
    for _pass in 0..2 {
        for y0 in (0..h).step_by(BAND as usize) {
            let y1 = (y0 + BAND).min(h);
            let sy0 = (y0 - HALO).max(0);
            let sy1 = (y1 + HALO).min(h);
            let sh = sy1 - sy0;
            let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                bands[c] = band_f(st, p_img[c], w, sy0, sh)?;
            }
            let prot = if p_protect >= 0 {
                band_b(st, p_protect, w, sy0, sh)?
            } else {
                Vec::new()
            };
            let rows = y1 - y0;
            let mut out: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                out[c] = band_f(st, p_img[c], w, y0, rows)?;
            }
            let mut dirty = false;
            let mut nb = [0f32; 25];
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let sj = sbase + x;
                    if p_protect >= 0 && prot[sj] != 0 {
                        continue;
                    }
                    let mut med = [0f32; 3];
                    let mut exc = [0f32; 3];
                    let mut thr = [0f32; 3];
                    for c in 0..3 {
                        let mut n = 0usize;
                        for dy in -2..=2 {
                            let yy = (y + dy).clamp(0, h - 1);
                            let b2 = ((yy - sy0) * w) as usize;
                            for dx in -2..=2 {
                                let xx = (x as i32 + dx).clamp(0, w - 1);
                                nb[n] = bands[c][b2 + xx as usize];
                                n += 1;
                            }
                        }
                        let mut sorted = nb;
                        sorted.sort_by(|a, b| a.total_cmp(b));
                        let m = sorted[12];
                        med[c] = m;
                        let mut dev = [0f32; 25];
                        for i in 0..25 {
                            dev[i] = (nb[i] - m).abs();
                        }
                        dev.sort_by(|a, b| a.total_cmp(b));
                        let sig = 1.4826 * dev[12];
                        exc[c] = bands[c][sj] - m;
                        thr[c] = (K * sig).max(FLOOR);
                    }
                    for c in 0..3 {
                        if exc[c] > thr[c] {
                            let o1 = (c + 1) % 3;
                            let o2 = (c + 2) % 3;
                            if exc[o1] < thr[o1] + OTHER_TOL && exc[o2] < thr[o2] + OTHER_TOL {
                                out[c][base + x] = med[c];
                                replaced_total += 1;
                                dirty = true;
                            }
                        }
                    }
                }
            }
            if dirty {
                for c in 0..3 {
                    st.write_band_f(p_img[c], y0, &out[c], rows)?;
                }
            }
        }
    }
    Ok(replaced_total)
}

/// 孤立尖峰清理 (见上; 先做快速否决, 结果与 `clean_spikes_s_reference` 逐位一致)。
pub fn clean_spikes_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_protect: i32, // -1 = 无保护平面
    w: i32,
    h: i32,
) -> PRes<i32> {
    // v3 修订设计 (夹具 lin_202.npy 实测驱动): 热像素经去马赛克扩散为
    // 同通道小十字, 3x3 窗 MAD 被污染导致阈值虚高漏检; 改 5x5 中位/
    // MAD (十字约 5-9 个污染值, 25 值中位/MAD 仍稳健), 两遍扫掠 (第
    // 一遍压平最亮中心后, 第二遍收拾暴露出的簇成员与边缘新尖峰)。
    const K: f32 = 5.0;
    const FLOOR: f32 = 0.010;
    const OTHER_TOL: f32 = 0.02;
    const BAND: i32 = 256;
    const HALO: i32 = 2;
    let mut replaced_total = 0i32;
    for _pass in 0..2 {
        for y0 in (0..h).step_by(BAND as usize) {
            let y1 = (y0 + BAND).min(h);
            let sy0 = (y0 - HALO).max(0);
            let sy1 = (y1 + HALO).min(h);
            let sh = sy1 - sy0;
            let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                bands[c] = band_f(st, p_img[c], w, sy0, sh)?;
            }
            let prot = if p_protect >= 0 {
                band_b(st, p_protect, w, sy0, sh)?
            } else {
                Vec::new()
            };
            let rows = y1 - y0;
            let mut out: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                out[c] = band_f(st, p_img[c], w, y0, rows)?;
            }
            let mut dirty = false;
            let mut nb = [0f32; 25];
            for y in y0..y1 {
                let sbase = ((y - sy0) * w) as usize;
                let base = ((y - y0) * w) as usize;
                for x in 0..w as usize {
                    let sj = sbase + x;
                    if p_protect >= 0 && prot[sj] != 0 {
                        continue;
                    }
                    // 快速否决 (与原逻辑逐位等价): 要触发必须 exc>thr>=FLOOR, 即 25 个邻值的
                    // 中位 < v-FLOOR, 故至少 13 个邻值 < v-FLOOR (这里放宽到 v-FLOOR/2 防舍入)。
                    // 实机 12.6M 像素里只有极少数像素有候选通道, 其余像素省掉 6 次 25 元素排序。
                    {
                        let xs = [
                            (x as i32 - 2).clamp(0, w - 1) as usize,
                            (x as i32 - 1).clamp(0, w - 1) as usize,
                            x,
                            (x as i32 + 1).clamp(0, w - 1) as usize,
                            (x as i32 + 2).clamp(0, w - 1) as usize,
                        ];
                        let mut rbs = [0usize; 5];
                        for (k, dy) in (-2..=2).enumerate() {
                            rbs[k] = (((y + dy).clamp(0, h - 1) - sy0) * w) as usize;
                        }
                        let mut cand = false;
                        for c in 0..3 {
                            let t = bands[c][sj] - 0.5 * FLOOR;
                            let mut cnt = 0u32;
                            for &rb in rbs.iter() {
                                for &xx in xs.iter() {
                                    cnt += (bands[c][rb + xx] < t) as u32;
                                }
                            }
                            if cnt >= 13 {
                                cand = true;
                                break;
                            }
                        }
                        if !cand {
                            continue;
                        }
                    }
                    let mut med = [0f32; 3];
                    let mut exc = [0f32; 3];
                    let mut thr = [0f32; 3];
                    for c in 0..3 {
                        let mut n = 0usize;
                        for dy in -2..=2 {
                            let yy = (y + dy).clamp(0, h - 1);
                            let b2 = ((yy - sy0) * w) as usize;
                            for dx in -2..=2 {
                                let xx = (x as i32 + dx).clamp(0, w - 1);
                                nb[n] = bands[c][b2 + xx as usize];
                                n += 1;
                            }
                        }
                        let mut sorted = nb;
                        sorted.sort_by(|a, b| a.total_cmp(b));
                        let m = sorted[12];
                        med[c] = m;
                        let mut dev = [0f32; 25];
                        for i in 0..25 {
                            dev[i] = (nb[i] - m).abs();
                        }
                        dev.sort_by(|a, b| a.total_cmp(b));
                        let sig = 1.4826 * dev[12];
                        exc[c] = bands[c][sj] - m;
                        thr[c] = (K * sig).max(FLOOR);
                    }
                    for c in 0..3 {
                        if exc[c] > thr[c] {
                            let o1 = (c + 1) % 3;
                            let o2 = (c + 2) % 3;
                            if exc[o1] < thr[o1] + OTHER_TOL && exc[o2] < thr[o2] + OTHER_TOL {
                                out[c][base + x] = med[c];
                                replaced_total += 1;
                                dirty = true;
                            }
                        }
                    }
                }
            }
            if dirty {
                for c in 0..3 {
                    st.write_band_f(p_img[c], y0, &out[c], rows)?;
                }
            }
        }
    }
    Ok(replaced_total)
}

/// 逐像素比值中位数: 对 stats 三元组取 e_c/e_o (仅 e_o > 0.05 的样本)。
fn median_ratio(px: &[[f32; 3]], c: usize, o: usize) -> f64 {
    let mut vals: Vec<f64> = Vec::with_capacity(px.len());
    for e in px {
        if e[o] > 0.05 && e[c] > 0.0 {
            vals.push(e[c] as f64 / e[o] as f64);
        }
    }
    if vals.len() < 5 {
        return f64::NAN;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    vals[vals.len() / 2]
}

/// 修复 #1: 流星高光削顶重建 (线性融合阶段, blend_meteor_cov_s 之前)。
///
/// 机制: 一级融合命中像素构成连通分量 (流星/卫星等瞬变结构); 分量内
/// 某通道若有 >=8 个像素挤在该通道分量最大值 1.5% 以内, 判定该通道
/// 在分量内被削顶 (平台)。用分量内未削顶亮像素的逐通道超出量之和
/// 测通道比, 对平台像素的被削通道按其它未削通道外推重建, 只增不减,
/// 上限为平台超出量的 4 倍。返回重建像素数。
#[allow(clippy::too_many_arguments)]
pub fn reconstruct_clip_s(
    st: &mut BandStore,
    p_mean: [i32; 3],
    p_max: [i32; 3],
    p_cov: i32,
    p_bg: [i32; 3],
    w: i32,
    h: i32,
    noise_sig: f32,
) -> PRes<i32> {
    const BAND: i32 = 256;
    // ---- 步骤 1: 一级命中掩膜 ----
    let p_hit = st.alloc_zeroed(U8)?;
    for y0 in (0..h).step_by(BAND as usize) {
        let rows = BAND.min(h - y0);
        let n = (rows * w) as usize;
        let mut mean: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            mean[c] = band_f(st, p_mean[c], w, y0, rows)?;
            mx[c] = band_f(st, p_max[c], w, y0, rows)?;
            bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
        }
        let cov = band_b(st, p_cov, w, y0, rows)?;
        let mut hit = vec![0u8; n];
        for j in 0..n {
            let cov_frac = cov[j] as f32 / 255.0;
            let cov_s = METEOR_OFFSET_MIN_SCALE + (1.0 - METEOR_OFFSET_MIN_SCALE) * cov_frac;
            for c in 0..3 {
                let off = (METEOR_K1 * bg[c][j].max(0.0)).max(METEOR_NS1 * noise_sig) * cov_s;
                if mx[c][j] > mean[c][j] * METEOR_RATIO_F + off && mx[c][j] > mean[c][j] {
                    hit[j] = 1;
                    break;
                }
            }
        }
        st.write_band_b(p_hit, y0, &hit, rows)?;
    }
    // ---- 步骤 2: 流式并查集标记 ----
    let p_lab = st.alloc(U32)?;
    let mut parent: Vec<i32> = vec![0; 1024];
    let mut n_lab = 0i32;
    let mut prev_lab = vec![0i32; w as usize];
    let mut cur_lab = vec![0i32; w as usize];
    let mut prev_hit = vec![0u8; w as usize];
    let mut cur_hit = vec![0u8; w as usize];
    for y in 0..h {
        st.read_band_b(p_hit, y, &mut cur_hit, 1)?;
        for x in 0..w as usize {
            if cur_hit[x] == 0 {
                cur_lab[x] = 0;
                continue;
            }
            let mut nb = [0i32; 4];
            let mut nn = 0usize;
            if x > 0 && cur_hit[x - 1] != 0 {
                nb[nn] = cur_lab[x - 1];
                nn += 1;
            }
            if y > 0 {
                if x > 0 && prev_hit[x - 1] != 0 {
                    nb[nn] = prev_lab[x - 1];
                    nn += 1;
                }
                if prev_hit[x] != 0 {
                    nb[nn] = prev_lab[x];
                    nn += 1;
                }
                if x + 1 < w as usize && prev_hit[x + 1] != 0 {
                    nb[nn] = prev_lab[x + 1];
                    nn += 1;
                }
            }
            if nn == 0 {
                n_lab += 1;
                if n_lab as usize >= parent.len() {
                    parent.resize(parent.len() * 2, 0);
                }
                parent[n_lab as usize] = n_lab;
                cur_lab[x] = n_lab;
            } else {
                let rep = nb[0];
                let r0 = find_root(&mut parent, nb[0]);
                for i in 1..nn {
                    let r = find_root(&mut parent, nb[i]);
                    if r != r0 {
                        parent[r as usize] = r0;
                    }
                }
                cur_lab[x] = rep;
            }
        }
        st.write_band_i(p_lab, y, &cur_lab, 1)?;
        std::mem::swap(&mut prev_lab, &mut cur_lab);
        std::mem::swap(&mut prev_hit, &mut cur_hit);
    }
    st.free_plane(p_hit);
    let nl = (n_lab + 1) as usize;
    // ---- 步骤 3a: 每根计数/包围盒/通道最大值/最大超出亮度 ----
    let mut cnt = vec![0i32; nl];
    let mut minx = vec![w; nl];
    let mut maxx = vec![0i32; nl];
    let mut miny = vec![h; nl];
    let mut maxy = vec![0i32; nl];
    let mut maxv = vec![[0f32; 3]; nl];
    let mut max_e_l = vec![0f32; nl];
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    cnt[r] += 1;
                    if (x as i32) < minx[r] {
                        minx[r] = x as i32;
                    }
                    if (x as i32) > maxx[r] {
                        maxx[r] = x as i32;
                    }
                    if y < miny[r] {
                        miny[r] = y;
                    }
                    if y > maxy[r] {
                        maxy[r] = y;
                    }
                    let j = base + x;
                    let mut e_l = 0f32;
                    for c in 0..3 {
                        if mx[c][j] > maxv[r][c] {
                            maxv[r][c] = mx[c][j];
                        }
                        e_l += [0.299, 0.587, 0.114][c] * (mx[c][j] - bg[c][j]).max(0.0);
                    }
                    if e_l > max_e_l[r] {
                        max_e_l[r] = e_l;
                    }
                }
            }
        }
    }
    if params::MiscParams::from_env().debug {
        let mut idx: Vec<usize> = (1..nl).filter(|&r| cnt[r] > 0).collect();
        idx.sort_by_key(|&r| -cnt[r]);
        eprintln!("[recon] components={} noise_sig={:.4}", idx.len(), noise_sig);
        for &r in idx.iter().take(6) {
            let diag = (((maxx[r] - minx[r]) as f64).powi(2) + ((maxy[r] - miny[r]) as f64).powi(2)).sqrt();
            eprintln!("[recon] comp root={} cnt={} diag={:.0} max_e_l={:.3} maxv=({:.3},{:.3},{:.3}) bbox=({}..{},{}..{})",
                r, cnt[r], diag, max_e_l[r], maxv[r][0], maxv[r][1], maxv[r][2], minx[r], maxx[r], miny[r], maxy[r]);
        }
    }
    // 分量筛选: 像素数/对角线达标且亮度显著 (与弱通道同量级门)
    let mut comp_ok = vec![false; nl];
    for r in 1..nl {
        if cnt[r] == 0 {
            continue;
        }
        let diag = (((maxx[r] - minx[r]) as f64).powi(2) + ((maxy[r] - miny[r]) as f64).powi(2)).sqrt();
        // 注: 计数上限不用弱通道的 6x (那是低门槛候选的线宽); 一级命中
        // 的流星横剖面含高斯翼约 8px 宽, 实测 cnt/diag ~ 8, 取 12x。
        comp_ok[r] = cnt[r] >= 25
            && diag >= 25.0
            && max_e_l[r] > 8.0 * noise_sig
            && (cnt[r] as f32) <= 12.0 * diag as f32 + 40.0;
    }
    // ---- 步骤 3b: 平台计数 ----
    let mut near = vec![[0i32; 3]; nl];
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
            }
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    if !comp_ok[r] {
                        continue;
                    }
                    let j = base + x;
                    for c in 0..3 {
                        if maxv[r][c] > 0.0 && mx[c][j] >= 0.985 * maxv[r][c] {
                            near[r][c] += 1;
                        }
                    }
                }
            }
        }
    }
    let mut plateau = vec![[false; 3]; nl];
    let mut any_plateau = vec![false; nl];
    for r in 1..nl {
        if !comp_ok[r] {
            continue;
        }
        for c in 0..3 {
            plateau[r][c] = near[r][c] >= 8;
            any_plateau[r] = any_plateau[r] || plateau[r][c];
        }
    }
    // ---- 步骤 3c: 未削顶亮像素的通道超出三元组 ----
    // 比值估计用逐像素比值的中位数: warp 涂抹使"半削顶"像素 (未达平台
    // 带但 G 已被削低) 与分量内亮星都会污染求和比 (夹具实测求和比
    // g/r=0.18, 真值约 1.1), 中位数对这两类污染稳健。
    let mut stats_px: Vec<Vec<[f32; 3]>> = (0..nl).map(|_| Vec::new()).collect();
    let mut n_stats = vec![0i32; nl];
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    if !comp_ok[r] || !any_plateau[r] {
                        continue;
                    }
                    let j = base + x;
                    let mut e = [0f32; 3];
                    let mut e_l = 0f32;
                    for c in 0..3 {
                        e[c] = mx[c][j] - bg[c][j];
                        e_l += [0.299, 0.587, 0.114][c] * e[c].max(0.0);
                    }
                    // 0.18: max_e_l 可能被分量内亮星抬高, 门太高会把流星
                    // 尾段 (未削顶统计的主力) 排除在外 (夹具实测驱动)。
                    if e_l < 0.18 * max_e_l[r] {
                        continue;
                    }
                    // 未削顶: 任一平台通道都未达平台带
                    let mut clean = true;
                    for c in 0..3 {
                        if plateau[r][c] && mx[c][j] >= 0.985 * maxv[r][c] {
                            clean = false;
                            break;
                        }
                    }
                    if !clean {
                        continue;
                    }
                    if e[0] <= 0.0 || e[1] <= 0.0 || e[2] <= 0.0 {
                        continue;
                    }
                    if stats_px[r].len() < 20000 {
                        stats_px[r].push(e);
                    }
                    n_stats[r] += 1;
                }
            }
        }
    }
    if params::MiscParams::from_env().debug {
        for r in 1..nl {
            if any_plateau[r] {
                eprintln!("[recon] plateau comp root={} near=({},{},{}) plateau=({},{},{}) n_stats={} ratios g/r={:.3} b/r={:.3}",
                    r, near[r][0], near[r][1], near[r][2],
                    plateau[r][0], plateau[r][1], plateau[r][2],
                    n_stats[r],
                    median_ratio(&stats_px[r], 1, 0),
                    median_ratio(&stats_px[r], 2, 0));
            }
        }
    }
    // ---- 步骤 3d: 写回重建 ----
    let mut reconstructed = 0i32;
    {
        let mut lab_row = vec![0i32; w as usize];
        for y0 in (0..h).step_by(BAND as usize) {
            let rows = BAND.min(h - y0);
            let mut mx: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            let mut bg: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                mx[c] = band_f(st, p_max[c], w, y0, rows)?;
                bg[c] = band_f(st, p_bg[c], w, y0, rows)?;
            }
            let mut dirty = [false; 3];
            for ly in 0..rows as usize {
                let y = y0 + ly as i32;
                st.read_band_i(p_lab, y, &mut lab_row, 1)?;
                let base = ly * w as usize;
                for x in 0..w as usize {
                    let lab = lab_row[x];
                    if lab == 0 {
                        continue;
                    }
                    let r = find_root(&mut parent, lab) as usize;
                    if !comp_ok[r] || !any_plateau[r] || n_stats[r] < 10 {
                        continue;
                    }
                    let j = base + x;
                    let mut e = [0f32; 3];
                    for c in 0..3 {
                        e[c] = mx[c][j] - bg[c][j];
                    }
                    let mut touched = false;
                    for c in 0..3 {
                        // 写回带放宽到 0.90*maxv: warp 双线性涂抹使削顶区
                        // 边缘像素低于平台值, 它们同样需要重建 (只增不减
                        // 且 est 须超过现值 2%, 不会误伤未削顶像素)。
                        if !plateau[r][c] || mx[c][j] < 0.90 * maxv[r][c] {
                            continue;
                        }
                        // 由其它未削顶通道外推
                        let mut ests: [f64; 2] = [0.0; 2];
                        let mut ne = 0usize;
                        for o in 0..3 {
                            if o == c {
                                continue;
                            }
                            if plateau[r][o] && mx[o][j] >= 0.985 * maxv[r][o] {
                                continue; // 该通道在此像素也削顶
                            }
                            if e[o] <= 0.0 {
                                continue;
                            }
                            let ratio = median_ratio(&stats_px[r], c, o); // E_c 每单位 E_o (中位)
                            if !(0.15..=6.0).contains(&ratio) {
                                continue;
                            }
                            ests[ne] = e[o] as f64 * ratio;
                            ne += 1;
                        }
                        if ne == 0 {
                            continue;
                        }
                        let mut est = if ne == 2 {
                            (ests[0] + ests[1]) / 2.0
                        } else {
                            ests[0]
                        };
                        let cap = 4.0 * (maxv[r][c] - bg[c][j]).max(0.0) as f64;
                        if est > cap {
                            est = cap;
                        }
                        if est > e[c] as f64 * 1.02 {
                            mx[c][j] = bg[c][j] + est as f32;
                            dirty[c] = true;
                            touched = true;
                        }
                    }
                    if touched {
                        reconstructed += 1;
                    }
                }
            }
            for c in 0..3 {
                if dirty[c] {
                    st.write_band_f(p_max[c], y0, &mx[c], rows)?;
                }
            }
        }
    }
    st.free_plane(p_lab);
    Ok(reconstructed)
}

/// 修复 #6 (v3.1.2 立, v3.1.3 扩展): 星核削顶重建 (堆栈域, 线性组装
/// 阶段, 流星融合之后)。
///
/// §21 定案: 星核偏红源于单帧传感器削顶——亮核 Bayer 单元 G/B 多数
/// 已顶格 (实测 42%/52%), 通量被钉死, R 尚有余量继续增长, 栈内呈
/// R/G、B/G 随亮度单调膨胀。旧修复 #1 只作用于流星命中分量的 max
/// 平面, 星核 (max≈mean, 非瞬变) 结构性进不了其掩膜, 故真机仅修正
/// 个位数像素。本函数直接在堆栈均值图上重建: 检测紧致亮核, 用核
/// 自身未削顶翼部 (r 7..12) 的通道能量分数 f_c, 在核心 (r<=6) 对
/// 明显低于 f_c * S (S=三通道超出之和) 的通道只增补齐, 多轮迭代
/// (补齐后 S 增大再补), 末轮对已判定削顶的核精确化到 f_c*S。
/// 参数由真实 25 帧集原型标定 (§22): 暗档色比漂移 0.00%, 亮-中
/// R/G 差关闭 81%、B/G 差关闭 77%; 合成削顶星夹具 9/9 回到真值
/// ±15% 内 (末轮精确化后)。
///
/// v3.1.3 扩展 (§24): v3.1.2 的色比抬升只改数值不改形状, 且对
/// 「已高于 f_c*S 的削顶通道」 (典型如 B: 本征向心集中, 平台值常
/// 高于 f_B*S) 永不触发——深饱和组 B/G 关闭仅约 1 成。先验证后动
/// 手: 逐星翼部锚定 PSF 外推在真实数据上不可靠 (星光在 r>=2.25
/// 已低于局部背景残差, 峰值预测误差 0.1x..3x), 故退到经验剖面级
/// 联缩放: 逐通道椭圆径向剖面 (矩心+椭圆率), 以低阈值统计核
/// (暗星为主, 未削顶) 的逐通道内比值 prof[b]/prof[b+1] (b=0..5)
/// 群体 p75 为形状参照; 逐核由 bin6 (r 3.0..3.5) 向内走链: 观测
/// >=97% 链预测视为干净并重新锚定, 否则该 bin 被压平、目标取链
/// 预测 (可跨越任意宽的平台), bin 中位平移写回 (保留像素间相对
/// 结构), 只增不减, bin0 另有 2.0x 安全帽与逐 bin 3x 帽; 之后
/// 接 v3.1.2 抬升 (原样)。级联仅作用于与参考帧星表匹配的核:
/// 流星头等瞬变源不在星表内, 只跳过级联步、抬升照旧 (流星头颜
/// 色由抬升修复, §23 达标, 不动); 主档流星掩膜不可用作门控——
/// 其在 ±4px 盒内的覆盖计数星核中位 29/81、流星头 31/81, 不可
/// 区分 (§24 校准实测)。紧致性门挡
/// 下的高亮弥散团块另走弥散补色: 须有平台证据 (某通道中心盘均
/// 值 >=2.5 且 >=0.93*相邻环均值) 才以大环带分数做只增色比抬升
/// (r<=10, 无精确轮); 无证据 (如星系核: 平滑尖峰、无平台、中心
/// 色比反低于翼部) 不动, 不伪造颜色。
///
/// 安全性: 只增不减; 峰值门 (亮度超出 > max(1.2, 40*bg, 100*sig))
/// 把未削顶的暗/中星挡在候选外; 紧致性门 (r 8..10 环均值 > 15% 峰
/// 值即跳过点核路径) 排除星系核等弥散目标与流星轨; p_excl (弱信
/// 号掩膜) 中心 4px 内有标记的核跳过——主档流星掩膜不可用作整体
/// 排除: 它在亮星核处因 max/mean 对比大面积命中, 会误杀全部目标
/// 星核 (§22 实测); 它只用于级联步的逐核门控。不新增 BandStore
/// 平面, 瞬时内存为带缓冲与逐核剖面 (~10MB 量级)。
pub struct StarReconStats {
    pub lift_px: i32,
    pub lift_cores: i32,
    pub cascade_px: i32,
    pub cascade_cores: i32,
    pub diffuse_px: i32,
    pub diffuse_blobs: i32,
}

const PROF_NB: usize = 28;

/// 椭圆径向剖面 (0.5px bin, 逐 bin 中位)。vals 与 re 等长。
fn prof_median(vals: &[f64], re: &[f32]) -> [f64; PROF_NB] {
    let mut bins: [Vec<f64>; PROF_NB] = Default::default();
    for (i, &v) in vals.iter().enumerate() {
        let b = ((re[i] / 0.5) as usize).min(PROF_NB - 1);
        bins[b].push(v);
    }
    let mut out = [f64::NAN; PROF_NB];
    for (b, bin) in bins.iter_mut().enumerate() {
        if bin.is_empty() {
            continue;
        }
        bin.sort_by(|a, c| a.total_cmp(c));
        let n = bin.len();
        out[b] = if n % 2 == 1 {
            bin[n / 2]
        } else {
            0.5 * (bin[n / 2 - 1] + bin[n / 2])
        };
    }
    out
}

/// 核几何: 矩心 (S>25% 峰, r<=6) 与椭圆率 (S>8% 峰, r<=9 二阶矩,
/// q 钳 [1, 2.5])。返回 (ox, oy, q, theta), 坐标为窗口内偏移 (px)。
fn core_geometry(
    s_of: &[f64],
    r_of: &[f32],
    wsz: usize,
    win: i32,
    peak_s: f64,
) -> (f64, f64, f64, f64) {
    let (mut sw, mut sx, mut sy) = (0f64, 0f64, 0f64);
    for iy in 0..wsz {
        for ix in 0..wsz {
            let i = iy * wsz + ix;
            if r_of[i] <= 6.0 && s_of[i] > 0.25 * peak_s {
                let wgt = s_of[i];
                sw += wgt;
                sx += wgt * (ix as i32 - win) as f64;
                sy += wgt * (iy as i32 - win) as f64;
            }
        }
    }
    let (ox, oy) = if sw > 0.0 {
        (sx / sw, sy / sw)
    } else {
        (0.0, 0.0)
    };
    let thr = 0.08 * peak_s;
    let (mut tw, mut mx, mut my) = (0f64, 0f64, 0f64);
    for iy in 0..wsz {
        for ix in 0..wsz {
            let i = iy * wsz + ix;
            if r_of[i] <= 9.0 && s_of[i] > thr {
                let wgt = s_of[i] - thr;
                tw += wgt;
                mx += wgt * (ix as i32 - win) as f64;
                my += wgt * (iy as i32 - win) as f64;
            }
        }
    }
    if tw <= 0.0 {
        return (ox, oy, 1.0, 0.0);
    }
    let (cxm, cym) = (mx / tw, my / tw);
    let (mut cxx, mut cyy, mut cxy) = (0f64, 0f64, 0f64);
    for iy in 0..wsz {
        for ix in 0..wsz {
            let i = iy * wsz + ix;
            if r_of[i] <= 9.0 && s_of[i] > thr {
                let wgt = s_of[i] - thr;
                let dx = (ix as i32 - win) as f64 - cxm;
                let dy = (iy as i32 - win) as f64 - cym;
                cxx += wgt * dx * dx;
                cyy += wgt * dy * dy;
                cxy += wgt * dx * dy;
            }
        }
    }
    cxx /= tw;
    cyy /= tw;
    cxy /= tw;
    let tr = cxx + cyy;
    let det = cxx * cyy - cxy * cxy;
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let l1 = tr / 2.0 + disc;
    let l2 = (tr / 2.0 - disc).max(1e-9);
    let q = (l1 / l2).sqrt().clamp(1.0, 2.5);
    let theta = 0.5 * (2.0 * cxy).atan2(cxx - cyy);
    (ox, oy, q, theta)
}

/// 椭圆半径图 (长轴沿 theta, 轴比 q)。
fn ellip_radius(ox: f64, oy: f64, q: f64, theta: f64, wsz: usize, win: i32) -> Vec<f32> {
    let (ct, st) = (theta.cos(), theta.sin());
    let mut re = vec![0f32; wsz * wsz];
    for iy in 0..wsz {
        for ix in 0..wsz {
            let dx = (ix as i32 - win) as f64 - ox;
            let dy = (iy as i32 - win) as f64 - oy;
            let u = dx * ct + dy * st;
            let v = -dx * st + dy * ct;
            re[iy * wsz + ix] = ((u / q) * (u / q) + v * v).sqrt() as f32;
        }
    }
    re
}

/// p75 (最近秩)。样本 <8 返回 None。取上四分位: 样本含大量已削
/// 顶核 (内比值被压向 1), 群体真实形状在分布上部。
fn pct75(mut v: Vec<f64>) -> Option<f64> {
    v.retain(|x| x.is_finite() && *x > 0.0);
    if v.len() < 8 {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((0.75 * v.len() as f64).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1);
    Some(v[idx])
}

#[allow(clippy::too_many_arguments)]
pub fn reconstruct_star_cores_s(
    st: &mut BandStore,
    p_img: [i32; 3],
    p_excl_a: i32,
    p_excl_b: i32,
    ref_stars: &[Star],
    w: i32,
    h: i32,
    noise_sig: f32,
    bg_lum: f32,
) -> PRes<StarReconStats> {
    const BAND: i32 = 128;
    const HALO: i32 = 24;
    const WIN: i32 = 22; // 窗口半宽
    const R_APPLY: f32 = 6.0;
    const WING: (f32, f32) = (7.0, 12.0);
    const BGANN: (f32, f32) = (15.0, 20.0);
    const RING: (f32, f32) = (8.0, 10.0);
    const TOL: f64 = 0.80;
    const COMPACT_MAX: f64 = 0.15;
    // v3.1.3 级联: 逐 bin 触发余量 (观测 >=97% 链预测即视为干净,
    // 重新锚定) 与 bin0 安全帽
    const CAS_TRIG: f64 = 0.97;
    const CAS_CAP01: f64 = 2.0;
    const CAS_BINS: usize = 6; // 级联覆盖 bin 0..=5, 锚 bin 6 (r 3.0..3.5)
    // v3.1.3 弥散补色: 峰值门/平台证据/作用半径
    const DIFF_PEAK_MIN: f64 = 6.0;
    const DIFF_PLAT: f64 = 0.93;
    const DIFF_CHAN_MIN: f64 = 2.5;
    const DIFF_WING: (f32, f32) = (12.0, 18.0);
    const DIFF_R: f32 = 10.0;
    let peak_thr = 1.2f32.max(40.0 * bg_lum).max(100.0 * noise_sig);
    // 统计相位专用低阈值: 暗星未削顶, 是内比值样本的主力 (亮核多
    // 已削顶, 直接统计会把形状参照压扁)。
    let stats_thr = 0.30f32.max(30.0 * noise_sig);
    let mut stats = StarReconStats {
        lift_px: 0,
        lift_cores: 0,
        cascade_px: 0,
        cascade_cores: 0,
        diffuse_px: 0,
        diffuse_blobs: 0,
    };

    // ---- 相位 1: 候选检测 (带式, 中央行内 5x5 局部极大) ----
    let mut cand: Vec<(i32, i32, f32)> = Vec::new(); // (y, x, peak_lum_excess)
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let sy0 = (y0 - HALO).max(0);
        let sy1 = (y1 + HALO).min(h);
        let srows = sy1 - sy0;
        let mut lum = vec![0f32; (srows * w) as usize];
        for c in 0..3 {
            let band = band_f(st, p_img[c], w, sy0, srows)?;
            let k = [0.299f32, 0.587, 0.114][c];
            for j in 0..lum.len() {
                lum[j] += k * band[j];
            }
        }
        let wu = w as usize;
        for y in y0..y1 {
            let ly = (y - sy0) as usize;
            if ly < 2 || ly + 2 >= srows as usize {
                continue;
            }
            for x in 2..(w - 2) {
                let xu = x as usize;
                let v = lum[ly * wu + xu];
                if v - bg_lum <= stats_thr {
                    continue;
                }
                let mut is_max = true;
                'nb: for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        if lum[((ly as i32 + dy) as usize) * wu + (xu as i32 + dx) as usize] > v {
                            is_max = false;
                            break 'nb;
                        }
                    }
                }
                if is_max {
                    cand.push((y, x, v - bg_lum));
                }
            }
        }
    }
    // ---- 全局 NMS: 峰值降序, 欧氏间距 <14 抑制 ----
    cand.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut all_cores: Vec<(i32, i32, f32)> = Vec::new();
    for &(y, x, ex) in &cand {
        if all_cores
            .iter()
            .any(|&(cy, cx, _)| (y - cy) * (y - cy) + (x - cx) * (x - cx) < 196)
        {
            continue;
        }
        all_cores.push((y, x, ex));
    }
    if all_cores.len() > 4000 {
        all_cores.truncate(4000);
    }
    // 重建核 = 超过峰值门者 (与 v3.1.2 同口径: NMS 亮者优先, 暗核不
    // 抑制亮核, 集合与旧实现一致); 统计核 = 全部 (含暗星)。
    let mut cores: Vec<(i32, i32)> = all_cores
        .iter()
        .filter(|&&(_, _, ex)| ex > peak_thr)
        .map(|&(y, x, _)| (y, x))
        .collect();
    let mut stats_cores: Vec<(i32, i32)> =
        all_cores.iter().map(|&(y, x, _)| (y, x)).collect();
    if params::MiscParams::from_env().debug {
        eprintln!(
            "[starcores] cand={} cores={} stats_cores={} peak_thr={:.3} bg_lum={:.4} noise_sig={:.4}",
            cand.len(),
            cores.len(),
            stats_cores.len(),
            peak_thr,
            bg_lum,
            noise_sig
        );
    }
    if cores.is_empty() && stats_cores.is_empty() {
        return Ok(stats);
    }
    // 按带分组 (核心中心所在带)
    cores.sort_by_key(|&(y, _)| y);
    stats_cores.sort_by_key(|&(y, _)| y);

    // 窗口几何查表 (45x45)
    let wsz = (2 * WIN + 1) as usize;
    let mut r_of = vec![0f32; wsz * wsz];
    for iy in 0..wsz {
        for ix in 0..wsz {
            let dx = ix as i32 - WIN;
            let dy = iy as i32 - WIN;
            r_of[iy * wsz + ix] = ((dx * dx + dy * dy) as f32).sqrt();
        }
    }

    // 窗口抽取 (含 BGANN 中位背景扣除), 与 v3.1.2 相位 2 同口径。
    let extract = |bands: &[Vec<f32>; 3], sy0: i32, cy: i32, cx: i32| -> (Vec<[f64; 3]>, [f64; 3]) {
        let wu = w as usize;
        let mut e = vec![[0f64; 3]; wsz * wsz];
        let mut ann: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for iy in 0..wsz {
            let gy = cy - WIN + iy as i32 - sy0;
            for ix in 0..wsz {
                let gx = cx - WIN + ix as i32;
                let j = (gy as usize) * wu + gx as usize;
                let r = r_of[iy * wsz + ix];
                for c in 0..3 {
                    let v = bands[c][j] as f64;
                    e[iy * wsz + ix][c] = v;
                    if r >= BGANN.0 && r <= BGANN.1 {
                        ann[c].push(v);
                    }
                }
            }
        }
        let mut bgv = [0f64; 3];
        for c in 0..3 {
            ann[c].sort_by(|a, b| a.total_cmp(b));
            bgv[c] = ann[c][ann[c].len() / 2];
            for px in e.iter_mut() {
                px[c] -= bgv[c];
            }
        }
        (e, bgv)
    };
    // S 图与 3x3 峰值
    let s_and_peak = |e: &[[f64; 3]]| -> (Vec<f64>, f64) {
        let mut s_of = vec![0f64; wsz * wsz];
        for (i, px) in e.iter().enumerate() {
            s_of[i] = px[0] + px[1] + px[2];
        }
        let mut peak_s = 0f64;
        for iy in (WIN - 1) as usize..=(WIN + 1) as usize {
            for ix in (WIN - 1) as usize..=(WIN + 1) as usize {
                peak_s = peak_s.max(s_of[iy * wsz + ix]);
            }
        }
        (s_of, peak_s)
    };
    // 紧致性门与翼部分数门 (点核路径与统计相位共用口径)
    let compact_ok = |s_of: &[f64], peak_s: f64| -> bool {
        let (mut ring_sum, mut ring_n) = (0f64, 0i32);
        for i in 0..s_of.len() {
            let r = r_of[i];
            if r >= RING.0 && r <= RING.1 {
                ring_sum += s_of[i];
                ring_n += 1;
            }
        }
        ring_n > 0 && ring_sum / ring_n as f64 <= COMPACT_MAX * peak_s
    };
    let wing_frac = |e: &[[f64; 3]], s_of: &[f64]| -> Option<[f64; 3]> {
        let (mut wing_s, mut wing_c) = (0f64, [0f64; 3]);
        for i in 0..s_of.len() {
            let r = r_of[i];
            if r >= WING.0 && r <= WING.1 {
                wing_s += s_of[i];
                for c in 0..3 {
                    wing_c[c] += e[i][c];
                }
            }
        }
        if wing_s <= 0.0 {
            return None;
        }
        let f = [wing_c[0] / wing_s, wing_c[1] / wing_s, wing_c[2] / wing_s];
        if f.iter().any(|&v| v <= 0.02 || v >= 0.96) {
            return None;
        }
        Some(f)
    };

    // ---- 相位 1.5 (v3.1.3): 群体内比值统计 ----
    // 逐带读图, 对通过点核门的核收集逐通道椭圆剖面内比值样本。
    let mut samples: [[Vec<f64>; 7]; 3] = Default::default(); // [c][b] prof[b]/prof[6] 样本
    {
        let mut ci = 0usize;
        for y0 in (0..h).step_by(BAND as usize) {
            let y1 = (y0 + BAND).min(h);
            let band_cores: Vec<(i32, i32)> = {
                let mut v = Vec::new();
                while ci < stats_cores.len() && stats_cores[ci].0 < y1 {
                    if stats_cores[ci].0 >= y0 {
                        v.push(stats_cores[ci]);
                    }
                    ci += 1;
                }
                v
            };
            if band_cores.is_empty() {
                continue;
            }
            let sy0 = (y0 - HALO).max(0);
            let sy1 = (y1 + HALO).min(h);
            let srows = sy1 - sy0;
            let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
            for c in 0..3 {
                bands[c] = band_f(st, p_img[c], w, sy0, srows)?;
            }
            for &(cy, cx) in &band_cores {
                if cx - WIN < 0 || cx + WIN >= w || cy - WIN < 0 || cy + WIN >= h {
                    continue;
                }
                let (e, _bgv) = extract(&bands, sy0, cy, cx);
                let (s_of, peak_s) = s_and_peak(&e);
                if peak_s <= 0.0 {
                    continue;
                }
                if !compact_ok(&s_of, peak_s) || wing_frac(&e, &s_of).is_none() {
                    continue;
                }
                let (ox, oy, q, theta) = core_geometry(&s_of, &r_of, wsz, WIN, peak_s);
                let re = ellip_radius(ox, oy, q, theta, wsz, WIN);
                for c in 0..3 {
                    let ch: Vec<f64> = e.iter().map(|p| p[c]).collect();
                    let prof = prof_median(&ch, &re);
                    // 存归一化剖面 prof[b]/prof[6]: 逐核比值在外 bin
                    // 被噪声小分母放大, 先聚合剖面再取比值更稳。
                    if peak_s >= 1.5 && (0..=6).all(|b| prof[b] > 0.0) {
                        for b in 0..=6 {
                            samples[c][b].push(prof[b] / prof[6]);
                        }
                    }
                }
            }
        }
    }
    let mut ratios: [[f64; 6]; 3] = [[0.0; 6]; 3];
    let mut npop: [[f64; 7]; 3] = [[0.0; 7]; 3];
    let mut cascade_on = true;
    for c in 0..3 {
        let mut np = [0f64; 7];
        for b in 0..7 {
            match pct75(std::mem::take(&mut samples[c][b])) {
                Some(v) => np[b] = v,
                None => cascade_on = false,
            }
        }
        npop[c] = np;
        if cascade_on {
            for b in 0..6 {
                ratios[c][b] = (np[b] / np[b + 1]).clamp(1.0, 3.0);
            }
        }
    }
    if params::MiscParams::from_env().debug {
        eprintln!(
            "[starcores] cascade_on={} ratios={:?}",
            cascade_on, ratios
        );
    }

    // 级联门控: 仅与参考帧星表匹配的核 (持续性星点)。流星头等瞬
    // 变源不在参考星表内, 天然排除——主档流星掩膜覆盖率在星核与
    // 流星头处不可区分 (实测中位 29/81 vs 流星头 31/81), 不可用。
    let ref_xy: Vec<(f32, f32)> = ref_stars.iter().map(|s| (s.x, s.y)).collect();
    let cas_allowed = |cx: i32, cy: i32| -> bool {
        ref_xy.iter().any(|&(sx, sy)| {
            (sx - cx as f32).abs() <= 3.0
                && (sy - cy as f32).abs() <= 3.0
                && (sx - cx as f32) * (sx - cx as f32) + (sy - cy as f32) * (sy - cy as f32)
                    <= 9.0
        })
    };

    // ---- 相位 2: 逐带读扩展带, 逐核重建, 写回中央行 ----
    let mut ci = 0usize;
    for y0 in (0..h).step_by(BAND as usize) {
        let y1 = (y0 + BAND).min(h);
        let band_cores: Vec<(i32, i32)> = {
            let mut v = Vec::new();
            while ci < cores.len() && cores[ci].0 < y1 {
                if cores[ci].0 >= y0 {
                    v.push(cores[ci]);
                }
                ci += 1;
            }
            v
        };
        if band_cores.is_empty() {
            continue;
        }
        let sy0 = (y0 - HALO).max(0);
        let sy1 = (y1 + HALO).min(h);
        let srows = sy1 - sy0;
        let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for c in 0..3 {
            bands[c] = band_f(st, p_img[c], w, sy0, srows)?;
        }
        let mut excl: Vec<u8> = Vec::new();
        if p_excl_a >= 0 || p_excl_b >= 0 {
            excl = vec![0u8; (srows * w) as usize];
            for p in [p_excl_a, p_excl_b] {
                if p >= 0 {
                    let eb = band_b(st, p, w, sy0, srows)?;
                    for j in 0..excl.len() {
                        if eb[j] != 0 {
                            excl[j] = 1;
                        }
                    }
                }
            }
        }
        let wu = w as usize;
        let mut dirty = false;
        let dbg = params::MiscParams::from_env().debug;
        let (mut sk_excl, mut sk_compact, mut sk_wing, sk_frac, mut sk_flat) =
            (0i32, 0i32, 0i32, 0i32, 0i32);
        for &(cy, cx) in &band_cores {
            if cx - WIN < 0 || cx + WIN >= w || cy - WIN < 0 || cy + WIN >= h {
                continue;
            }
            // 流星/弱信号掩膜: 中心切比雪夫 4px 内有标记即跳过
            if !excl.is_empty() {
                let mut bad = false;
                'ex: for dy in -4i32..=4 {
                    for dx in -4i32..=4 {
                        let yy = cy + dy - sy0;
                        let xx = cx + dx;
                        if yy >= 0 && yy < srows && xx >= 0 && xx < w {
                            if excl[(yy * w + xx) as usize] != 0 {
                                bad = true;
                                break 'ex;
                            }
                        }
                    }
                }
                if bad {
                    sk_excl += 1;
                    continue;
                }
            }
            // 级联门控: 无参考星匹配的核 (流星头等瞬变源) 只挡级
            // 联步, 不挡抬升。
            let cas_blocked = !cas_allowed(cx, cy);
            let (mut e, bgv) = extract(&bands, sy0, cy, cx);
            let (s_of, peak_s) = s_and_peak(&e);
            if peak_s <= 0.0 {
                sk_flat += 1;
                continue;
            }
            let f_opt = if compact_ok(&s_of, peak_s) {
                wing_frac(&e, &s_of)
            } else {
                None
            };
            if f_opt.is_none() && !compact_ok(&s_of, peak_s) {
                // 紧致性门未过: 先看弥散补色 (高亮团块+平台证据)
                sk_compact += 1;
                if peak_s >= DIFF_PEAK_MIN {
                    // 平台证据: 某通道中心盘 (r<=1) 均值高且与相邻环
                    // (1<r<=2) 均值近齐平
                    let mut evidence = false;
                    for c in 0..3 {
                        let (mut dsum, mut dn, mut rsum, mut rn) = (0f64, 0i32, 0f64, 0i32);
                        for i in 0..e.len() {
                            let r = r_of[i];
                            if r <= 1.0 {
                                dsum += e[i][c];
                                dn += 1;
                            } else if r <= 2.0 {
                                rsum += e[i][c];
                                rn += 1;
                            }
                        }
                        if dn > 0 && rn > 0 {
                            let dm = dsum / dn as f64;
                            let rm = rsum / rn as f64;
                            if dm >= DIFF_CHAN_MIN && dm >= DIFF_PLAT * rm {
                                evidence = true;
                            }
                        }
                    }
                    if evidence {
                        // 大环带分数 (团块自身外围颜色)
                        let (mut ws, mut wc) = (0f64, [0f64; 3]);
                        for i in 0..e.len() {
                            let r = r_of[i];
                            if r >= DIFF_WING.0 && r <= DIFF_WING.1 {
                                ws += s_of[i];
                                for c in 0..3 {
                                    wc[c] += e[i][c];
                                }
                            }
                        }
                        if ws > 0.0 {
                            let fd = [wc[0] / ws, wc[1] / ws, wc[2] / ws];
                            if fd.iter().all(|&v| v > 0.02 && v < 0.96) {
                                let mut touched: Vec<usize> = Vec::new();
                                for _ in 0..4 {
                                    for i in 0..e.len() {
                                        if r_of[i] > DIFF_R {
                                            continue;
                                        }
                                        let sc = e[i][0] + e[i][1] + e[i][2];
                                        if sc <= 0.08 * peak_s {
                                            continue;
                                        }
                                        for c in 0..3 {
                                            let pred = fd[c] * sc;
                                            if pred > 0.05 && e[i][c] < TOL * pred {
                                                e[i][c] = pred;
                                                touched.push(i);
                                            }
                                        }
                                    }
                                }
                                if !touched.is_empty() {
                                    touched.sort_unstable();
                                    touched.dedup();
                                    stats.diffuse_px += touched.len() as i32;
                                    stats.diffuse_blobs += 1;
                                    dirty = true;
                                    for &i in &touched {
                                        let iy = i / wsz;
                                        let ix = i % wsz;
                                        let gy = cy - WIN + iy as i32 - sy0;
                                        let gx = cx - WIN + ix as i32;
                                        let j = (gy as usize) * wu + gx as usize;
                                        for c in 0..3 {
                                            bands[c][j] = (e[i][c] + bgv[c]) as f32;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                continue;
            }
            if f_opt.is_none() {
                sk_wing += 1;
                continue;
            }
            let f = f_opt.unwrap();
            let mut touched: Vec<usize> = Vec::new();
            // ---- v3.1.3 级联步: 逐通道内剖面由外向内恢复 ----
            let mut cas_changed = false;
            if cascade_on && !cas_blocked {
                let (ox, oy, q, theta) = core_geometry(&s_of, &r_of, wsz, WIN, peak_s);
                let re = ellip_radius(ox, oy, q, theta, wsz, WIN);
                let bidx: Vec<usize> = re
                    .iter()
                    .map(|&r| ((r / 0.5) as usize).min(PROF_NB - 1))
                    .collect();
                // 先逐通道算目标剖面 (不改 e), 再统一应用。
                let mut tgts: [[f64; CAS_BINS]; 3] = [[0.0; CAS_BINS]; 3];
                let mut profs: [[f64; PROF_NB]; 3] = [[0.0; PROF_NB]; 3];
                let mut chan_ok = [false; 3];
                for c in 0..3 {
                    let ch: Vec<f64> = e.iter().map(|p| p[c]).collect();
                    let prof = prof_median(&ch, &re);
                    profs[c] = prof;
                    if !(prof[6] > 0.0 && (0..6).all(|b| prof[b] > 0.0)) {
                        continue;
                    }
                    // G1 锚点健全门: 本核中心/翼比不得比群体聚合形
                    // 状 (npop[c][0] = p75 的 prof[0]/prof[6]) 低 4 倍
                    // 以上——低者是延展亮结构 (锚点本身是亮源的一部
                    // 分), 链式外推会爆炸, 整通道跳过。
                    if prof[0] < 0.25 * npop[c][0] * prof[6] {
                        continue;
                    }
                    // 由外向内走链: 以 bin6 为初始可信锚, 每步以群体
                    // 比值预测内层 bin; 观测 >= CAS_TRIG*预测 视为干
                    // 净并重新锚定, 否则该 bin 被压平, 目标=链预测。
                    let mut tgt = [0f64; CAS_BINS];
                    let mut trusted = prof[6];
                    for b in (0..CAS_BINS).rev() {
                        let pred = trusted * ratios[c][b];
                        if prof[b] >= CAS_TRIG * pred {
                            tgt[b] = prof[b];
                            trusted = prof[b];
                        } else {
                            tgt[b] = pred;
                            trusted = pred;
                        }
                    }
                    tgt[0] = tgt[0].min(CAS_CAP01 * tgt[1]);
                    for b in 0..CAS_BINS {
                        tgt[b] = tgt[b].min(3.0 * prof[b]);
                    }
                    tgts[c] = tgt;
                    chan_ok[c] = true;
                }
                // G2 总量帽: 级联新增通量 (三通道, bin 像素数加权) 不
                // 得超过观测核通量 (r<=6) 的 75%——只补被削掉的部
                // 分; 超限则全部 delta 等比缩放。
                let mut added = 0f64;
                let mut obs_flux = 0f64;
                for i in 0..e.len() {
                    if r_of[i] <= R_APPLY {
                        obs_flux += s_of[i];
                    }
                    let b = bidx[i];
                    if b < CAS_BINS {
                        for c in 0..3 {
                            if chan_ok[c] {
                                let d = tgts[c][b] - profs[c][b];
                                if d > 0.0 {
                                    added += d;
                                }
                            }
                        }
                    }
                }
                let scale = if added > 0.75 * obs_flux && added > 0.0 {
                    0.75 * obs_flux / added
                } else {
                    1.0
                };
                let mut ctouched: Vec<usize> = Vec::new();
                for c in 0..3 {
                    if !chan_ok[c] {
                        continue;
                    }
                    for b in 0..CAS_BINS {
                        let delta = (tgts[c][b] - profs[c][b]) * scale;
                        if delta > 0.0 {
                            for i in 0..e.len() {
                                if bidx[i] == b {
                                    e[i][c] += delta;
                                    ctouched.push(i);
                                }
                            }
                        }
                    }
                }
                if !ctouched.is_empty() {
                    ctouched.sort_unstable();
                    ctouched.dedup();
                    stats.cascade_px += ctouched.len() as i32;
                    stats.cascade_cores += 1;
                    cas_changed = true;
                    touched.extend_from_slice(&ctouched);
                }
            }
            // 级联改动后刷新 S/峰值 (抬升门限口径)
            let peak_s = if cas_changed {
                let (_s2, p2) = s_and_peak(&e);
                p2
            } else {
                peak_s
            };
            // ---- v3.1.2 抬升 (原样): 只增补齐 ----
            // 前 4 轮以 TOL 为触发容差 (挡色差 PSF/噪声级亏损), 末轮
            // 对已判定削顶的核做收尾精确化 (tol=1.0, 只增补到恰
            // f_c*S), 消除容差带的残余色偏 (§22 夹具标定)。
            for it in 0..5 {
                let tol = if it < 4 { TOL } else { 1.0 };
                for i in 0..e.len() {
                    if r_of[i] > R_APPLY {
                        continue;
                    }
                    let sc = e[i][0] + e[i][1] + e[i][2];
                    if sc <= 0.08 * peak_s {
                        continue;
                    }
                    for c in 0..3 {
                        let pred = f[c] * sc;
                        if pred > 0.05 && e[i][c] < tol * pred {
                            e[i][c] = pred;
                            touched.push(i);
                        }
                    }
                }
            }
            if touched.is_empty() {
                continue;
            }
            touched.sort_unstable();
            touched.dedup();
            stats.lift_px += touched.len() as i32;
            stats.lift_cores += 1;
            dirty = true;
            for &i in &touched {
                let iy = i / wsz;
                let ix = i % wsz;
                let gy = cy - WIN + iy as i32 - sy0;
                let gx = cx - WIN + ix as i32;
                let j = (gy as usize) * wu + gx as usize;
                for c in 0..3 {
                    bands[c][j] = (e[i][c] + bgv[c]) as f32;
                }
            }
            // 注: 同带内后续核窗口若与已改像素重叠, 读到的是 bands 内
            // 已更新值 (NMS 间距 14 > 作用直径 13, 核心互不重叠, 翼部
            // 只读不写, 故无相互污染)。
        }
        if dbg && (sk_excl + sk_compact + sk_wing + sk_frac + sk_flat) > 0 {
            eprintln!(
                "[starcores] band y0={} skips: excl={} compact={} wing={} frac={} flat={}",
                y0, sk_excl, sk_compact, sk_wing, sk_frac, sk_flat
            );
        }
        if dirty {
            let rows = y1 - y0;
            for c in 0..3 {
                let off = ((y0 - sy0) * w) as usize;
                st.write_band_f(
                    p_img[c],
                    y0,
                    &bands[c][off..off + (rows * w) as usize],
                    rows,
                )?;
            }
        }
    }
    Ok(stats)
}

