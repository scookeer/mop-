//! 可关闭的轨迹清单: 修补与补丁。

use super::*;

/// 轨迹清单条目。
#[derive(Clone, Debug)]
pub struct TrailInfo {
    pub craft: bool,
    pub why: String,
    pub name: String,
    pub len: f32,
    /// 引擎帧序与几何端点 (流星雨视频时间线用)。
    pub frame: u16,
    pub p0: (f32, f32),
    pub p1: (f32, f32),
    /// 头端: 0=p0, 1=p1, -1=未知 (见 satellite::head_direction)。
    pub head: i32,
    pub head_ratio: f32,
}

/// 事后去除轨迹用的补丁: 把 "扣掉全部轨迹增量" 的画面走一遍同样的调性,
/// 在 `p_alt` 上去掉全部轨迹: 去除值 = 周围成品背景 + 融合前 (均值堆栈)
/// 在该处的起伏。不从成品里减增量, 因此后续非线性处理不会留下彩色残影,
/// 轨迹下面的星点也按均值堆栈保留。
pub(super) fn inpaint_trails(
    store: &mut BandStore,
    p_img: [i32; 3],
    p_alt: [i32; 3],
    trails: &[satellite::Trail],
    w: i32,
    h: i32,
) -> LRes<()> {
    const R: i32 = 12;
    let mut covered = std::collections::HashSet::<u32>::new();
    for t in trails {
        covered.extend(t.cov.iter().copied());
    }
    let med = |v: &mut Vec<f32>| -> f32 {
        if v.is_empty() {
            return 0.0;
        }
        let m = v.len() / 2;
        *v.select_nth_unstable_by(m, |a, b| a.total_cmp(b)).1
    };
    for c in 0..3 {
        let mut rows = std::collections::BTreeMap::<i32, Vec<f32>>::new();
        let mut out = std::collections::BTreeMap::<i32, Vec<(usize, f32)>>::new();
        for t in trails {
            let own: std::collections::HashMap<u32, f32> =
                t.cov.iter().zip(&t.before).map(|(&i, b)| (i, b[c])).collect();
            let (mut ring, mut base) = (Vec::new(), Vec::new());
            for (&i, b) in t.cov.iter().zip(&t.before) {
                let (x, y) = ((i % w as u32) as i32, (i / w as u32) as i32);
                ring.clear();
                base.clear();
                for yy in (y - R).max(0)..(y + R + 1).min(h) {
                    if !rows.contains_key(&yy) {
                        let mut row = vec![0f32; w as usize];
                        store.read_band_f(p_img[c], yy, &mut row, 1)?;
                        rows.insert(yy, row);
                    }
                    let row = &rows[&yy];
                    for xx in (x - R).max(0)..(x + R + 1).min(w) {
                        let j = (yy * w + xx) as u32;
                        if let Some(&v) = own.get(&j) {
                            base.push(v);
                        } else if !covered.contains(&j) {
                            ring.push(row[xx as usize]);
                        }
                    }
                }
                let (mf, mb) = (med(&mut ring), med(&mut base));
                // 降噪后的成品比均值堆栈平滑, 小起伏按两者噪声比例收缩
                let mut df: Vec<f32> = ring.iter().map(|v| (v - mf).abs()).collect();
                let mut db: Vec<f32> = base.iter().map(|v| (v - mb).abs()).collect();
                let (sf, sb) = (1.48 * med(&mut df), 1.48 * med(&mut db));
                let mut d = b[c] - mb;
                if sb > 0.0 && d.abs() < 3.0 * sb {
                    d *= (sf / sb).min(1.0);
                }
                out.entry(y).or_default().push((x as usize, (mf + d).max(0.0)));
            }
        }
        for (y, list) in out {
            let mut row = vec![0f32; w as usize];
            store.read_band_f(p_alt[c], y, &mut row, 1)?;
            for (x, v) in list {
                row[x] = v;
            }
            store.write_band_f(p_alt[c], y, &row, 1)?;
        }
    }
    Ok(())
}

/// 记录各轨迹周围像素在保留/去除两种状态下的成品值。
/// 格式 (小端): "SFTR2\0\0\0", w, h, 轨迹数, 是否含 16 位; 每条轨迹:
/// frame u32, p0/p1 f32x4, head i32, head_ratio f32, 像素数, 随后每像素
/// idx u32, argb 保留/去除 u32x2, 含 16 位时再跟 lin16 保留/去除、
/// disp16 保留/去除各 3xu16。旧 SFTR1 (无轨迹元数据) 读取端仍兼容。
#[allow(clippy::too_many_arguments)]
pub(super) fn build_trail_patch(
    store: &mut BandStore,
    p_img: [i32; 3],
    p_argb: i32,
    trails: &[satellite::Trail],
    opt: &LinOptions,
    prog: &mut Prog,
    n: i32,
    w: i32,
    h: i32,
    r: &mut LinResult,
) -> LRes<Vec<u8>> {
    let mut p_alt = [-1i32; 3];
    for c in 0..3 {
        p_alt[c] = store.alloc(F32)?;
        copy_f32_plane(store, p_img[c], p_alt[c], w, h)?;
    }
    inpaint_trails(store, p_img, p_alt, trails, w, h)?;
    let (keep_lin, keep_disp) = (r.lin16_planes, r.disp16_planes);
    let (mut t_e, mut t_t) = (0.0, 0.0);
    let alt_argb = tone_phase(-1, -1, store, p_alt, opt, prog, n, w, h, r, &mut t_e, &mut t_t)?;
    let (alt_lin, alt_disp) = (r.lin16_planes, r.disp16_planes);
    r.lin16_planes = keep_lin;
    r.disp16_planes = keep_disp;
    let has16 = opt.export_float && keep_lin[0] >= 0 && keep_disp[0] >= 0;

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"SFTR2\0\0\0");
    for v in [w as u32, h as u32, trails.len() as u32, has16 as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let mut ri = vec![0i32; w as usize];
    let mut rh = vec![0u16; w as usize];
    for t in trails {
        // 调性末尾的色度平滑会波及相邻几个像素, 周围一并记录
        let mut set = std::collections::BTreeSet::new();
        for &i in &t.cov {
            let (x, y) = ((i % w as u32) as i32, (i / w as u32) as i32);
            for yy in (y - 3).max(0)..(y + 4).min(h) {
                for xx in (x - 3).max(0)..(x + 4).min(w) {
                    set.insert((yy * w + xx) as u32);
                }
            }
        }
        let idx: Vec<u32> = set.into_iter().collect();
        let mut argb = vec![[0u32; 2]; idx.len()];
        for (side, plane) in [p_argb, alt_argb].into_iter().enumerate() {
            let mut cur = -1i32;
            for (k, &i) in idx.iter().enumerate() {
                let y = (i / w as u32) as i32;
                if y != cur {
                    store.read_band_i(plane, y, &mut ri, 1)?;
                    cur = y;
                }
                argb[k][side] = ri[(i % w as u32) as usize] as u32;
            }
        }
        let mut v16 = vec![[0u16; 12]; if has16 { idx.len() } else { 0 }];
        if has16 {
            let planes = [keep_lin, alt_lin, keep_disp, alt_disp];
            for (g, set3) in planes.into_iter().enumerate() {
                for c in 0..3 {
                    let mut cur = -1i32;
                    for (k, &i) in idx.iter().enumerate() {
                        let y = (i / w as u32) as i32;
                        if y != cur {
                            store.read_band_h(set3[c], y, &mut rh, 1)?;
                            cur = y;
                        }
                        v16[k][g * 3 + c] = rh[(i % w as u32) as usize];
                    }
                }
            }
        }
        let (head, head_ratio) = satellite::head_direction(t, w, h);
        out.extend_from_slice(&(t.frame as u32).to_le_bytes());
        for v in [t.p0.0, t.p0.1, t.p1.0, t.p1.1, head_ratio] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&head.to_le_bytes());
        out.extend_from_slice(&(idx.len() as u32).to_le_bytes());
        for (k, &i) in idx.iter().enumerate() {
            out.extend_from_slice(&i.to_le_bytes());
            out.extend_from_slice(&argb[k][0].to_le_bytes());
            out.extend_from_slice(&argb[k][1].to_le_bytes());
            if has16 {
                for v in v16[k] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }
    for p in p_alt {
        store.free_plane(p);
    }
    store.free_plane(alt_argb);
    if has16 {
        for p in alt_lin.into_iter().chain(alt_disp) {
            store.free_plane(p);
        }
    }
    Ok(out)
}
