//! 星轨模式。

use super::*;

// ================= 星轨模式 =================

/// 星轨输入诊断。计数单位为 RGB 通道样本，而不是像素数；只观察输入，不参与像素决策。
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct TrailInputDiagnostics {
    pub(super) invalid_samples: u64,
    pub(super) negative_samples: u64,
    pub(super) above_one_samples: u64,
    pub(super) max_finite_sample: f32,
}

impl TrailInputDiagnostics {
    #[inline]
    pub(super) fn observe(&mut self, sample: f32) {
        if !sample.is_finite() {
            self.invalid_samples = self.invalid_samples.saturating_add(1);
            return;
        }
        if sample < 0.0 {
            self.negative_samples = self.negative_samples.saturating_add(1);
        } else {
            if sample > 1.0 {
                self.above_one_samples = self.above_one_samples.saturating_add(1);
            }
            self.max_finite_sample = self.max_finite_sample.max(sample);
        }
    }
}

/// 星轨像素累积: 先衰减历史轨迹, 再与当前帧取最大。
/// 非有限输入按 0 处理, 防止单个 NaN/Infinity 污染输出像素链。
#[inline]
pub(super) fn trail_accumulate_value(previous: f32, sample: f32, fade_k: f32) -> f32 {
    let prev = if previous.is_finite() { previous.max(0.0) } else { 0.0 };
    let curr = if sample.is_finite() { sample.max(0.0) } else { 0.0 };
    let fade = if fade_k.is_finite() { fade_k.clamp(0.0, 1.0) } else { 1.0 };
    (prev * fade).max(curr)
}

/// 星轨渐隐: 每帧先把已累积的轨迹乘以衰减因子, 再与新帧取最大。
/// 因子 k = 1 − 1/τ, τ = n × {1/2, 1/4, 1/8} (至少 2 帧); level 0 或 n<3 返回 1 (不衰减)。

/// R34 星轨缺口填补辅助核: 在不压暗已有轨迹的前提下，
/// 将短时快门间隔或薄云遮挡造成的局部断轨向邻域亮包络平滑桥接。
#[inline]
#[allow(dead_code)]
/// 星轨缺口填补强度映射: level 0 关; 1/2/3 对应 0.45 / 0.70 / 0.90。
#[inline]
pub fn trail_gap_fill_strength(level: i32) -> f32 {
    match level {
        1 => 0.45,
        2 => 0.70,
        3.. => 0.90,
        _ => 0.0,
    }
}

pub(super) fn trail_accumulate_gap_fill(accum: f32, neighbor_envelope: f32, strength: f32) -> f32 {
    let a = if accum.is_finite() { accum.max(0.0) } else { 0.0 };
    let env = if neighbor_envelope.is_finite() { neighbor_envelope.max(0.0) } else { 0.0 };
    let s = if strength.is_finite() { strength.clamp(0.0, 1.0) } else { 0.0 };
    let gap = (env - a).max(0.0);
    a + s * gap
}

pub fn trail_fade_factor(level: i32, n: i32) -> f32 {
    if level <= 0 || n < 3 {
        return 1.0;
    }
    let frac = match level {
        1 => 0.5,
        2 => 0.25,
        _ => 0.125,
    };
    let tau = (n as f32 * frac).max(2.0);
    1.0 - 1.0 / tau
}

pub(super) fn stack_trails(
    src: &mut dyn LinearSource,
    opt: &LinOptions,
    prog: &mut Prog,
) -> LRes<LinResult> {
    let n = src.count();
    let (w, h) = (src.width(), src.height());
    let mut r = LinResult::default();
    r.w = w;
    r.h = h;
    r.frame_sources = (0..n).map(|i| src.source_label(i).to_string()).collect();
    r.rendered_input = (0..n).all(|i| !src.is_raw(i));
    r.valid_frames = n;
    // v3.1.4-diag 计时 (星轨: 仅解码/导出/总计)
    let t_start = std::time::Instant::now();
    let mut t_decode = 0f64;
    let mut t_export = 0f64;
    let mut input_diag = TrailInputDiagnostics::default();
    r.interp_kernel = "none".to_string(); // 星轨不做对齐 warp
    r.interp_kernel_requested = opt.interp_kernel_requested.clone();
    let mut sum = String::new();
    sum.push_str(&format!("线性堆栈 · 星轨模式: {} 张 · {}×{}\n", n, w, h));
    sum.push_str("重采样核: none (星轨无 warp)\n");
    sum.push_str(&fallback_note(src));
    let mut store = new_band_store(opt, w, h)?;
    let fade_k = trail_fade_factor(opt.trail_fade, n);
    if fade_k < 1.0 {
        sum.push_str(&format!("渐隐尾迹: 已启用 (每帧衰减 {:.1}%, 尾长约 {:.0} 帧)\n", (1.0 - fade_k) * 100.0, 1.0 / (1.0 - fade_k)));
    }
    let res = (|| -> LRes<i32> {
        let p_img = [
            store.alloc_zeroed(F32)?,
            store.alloc_zeroed(F32)?,
            store.alloc_zeroed(F32)?,
        ];
        // 星轨生长视频数据 (opt-in): 逐像素最后显著增长帧号 + 首帧线性底图。
        // 只记录不参与累积决策, 成图数值不变。
        let growth = opt.trail_growth && n >= 2;
        let p_growth = if growth { store.alloc_zeroed(U16)? } else { -1 };
        let p_base = if growth {
            [store.alloc_zeroed(F32)?, store.alloc_zeroed(F32)?, store.alloc_zeroed(F32)?]
        } else { [-1; 3] };
        let mut band_r = vec![0f32; (BAND_READ * w) as usize];
        let mut band_g = vec![0f32; (BAND_READ * w) as usize];
        let mut band_b = vec![0f32; (BAND_READ * w) as usize];
        for i in 0..n {
            report(prog, i + 1, n, &format!("正在合成星轨 {} / {}…", i + 1, n));
            let t_bf = std::time::Instant::now();
            src.begin_frame(i)?;
            t_decode += t_bf.elapsed().as_secs_f64();
            let fr = (|| -> LRes<()> {
                for y0 in (0..h).step_by(BAND_READ as usize) {
                    let y1 = (y0 + BAND_READ).min(h);
                    let rows = y1 - y0;
                    let bn = (rows * w) as usize;
                    src.read_band(y0, y1, &mut band_r[..bn], &mut band_g[..bn], &mut band_b[..bn])?;
                    if growth && i == 0 {
                        for c in 0..3 {
                            store.write_band_f(p_base[c], y0, [&band_r, &band_g, &band_b][c], rows)?;
                        }
                    }
                    let mut imgs = [
                        posts::band_f(&mut store, p_img[0], w, y0, rows)?,
                        posts::band_f(&mut store, p_img[1], w, y0, rows)?,
                        posts::band_f(&mut store, p_img[2], w, y0, rows)?,
                    ];
                    if growth && i > 0 {
                        let mut grow = vec![0u16; bn];
                        store.read_band_h(p_growth, y0, &mut grow, rows)?;
                        for j in 0..bn {
                            let prev = 0.299 * imgs[0][j] + 0.587 * imgs[1][j] + 0.114 * imgs[2][j];
                            let cur = 0.299 * band_r[j] + 0.587 * band_g[j] + 0.114 * band_b[j];
                            if cur.is_finite() && cur > prev * fade_k * 1.02 + 0.002 {
                                grow[j] = i.min(u16::MAX as i32) as u16;
                            }
                        }
                        store.write_band_h(p_growth, y0, &grow, rows)?;
                    }
                    for c in 0..3 {
                        let srcb = [&band_r, &band_g, &band_b][c];
                        for j in 0..bn {
                            input_diag.observe(srcb[j]);
                            imgs[c][j] = trail_accumulate_value(imgs[c][j], srcb[j], fade_k);
                        }
                        store.write_band_f(p_img[c], y0, &imgs[c], rows)?;
                    }
                }
                Ok(())
            })();
            src.end_frame();
            fr?;
        }
        if opt.export_float {
            let t_snap = std::time::Instant::now();
            let lin16 = snapshot16_s(&mut store, p_img, w, h)?;
            t_export += t_snap.elapsed().as_secs_f64();
            r.lin16_planes = lin16;
        }
        if opt.export_fits32 {
            let t_snap = std::time::Instant::now();
            r.lin32_planes = snapshot32_s(&mut store, p_img, w, h)?;
            t_export += t_snap.elapsed().as_secs_f64();
        }
        report(prog, n, n, "正在做最终调色…");
        let p_argb = store.alloc(U32)?;
        let disp16 = if opt.export_float {
            Some([store.alloc(U16)?, store.alloc(U16)?, store.alloc(U16)?])
        } else {
            None
        };
        if r.rendered_input {
            posts::encode_srgb_s(&mut store, p_img, p_argb, w, h, disp16, -1)?;
        } else {
            posts::tone_map16_s(&mut store, p_img, p_argb, w, h, opt.enhance_mode, par_threads(opt), disp16)?;
        }
        posts::chroma_smooth_s(&mut store, p_argb, w, h)?;
        if let Some(d) = disp16 {
            posts::apply_chroma16(&mut store, p_argb, d, w, h)?;
            r.disp16_planes = d;
        }
        if growth {
            // 首帧底图走同一末端调色, 与成图同口径 (地面冻结在首帧)
            let p_base_argb = store.alloc(U32)?;
            if r.rendered_input {
                posts::encode_srgb_s(&mut store, p_base, p_base_argb, w, h, None, -1)?;
            } else {
                posts::tone_map16_s(&mut store, p_base, p_base_argb, w, h, opt.enhance_mode, par_threads(opt), None)?;
            }
            posts::chroma_smooth_s(&mut store, p_base_argb, w, h)?;
            r.growth_plane = p_growth;
            r.growth_base_plane = p_base_argb;
            for c in 0..3 {
                store.free_plane(p_base[c]);
            }
        }
        for c in 0..3 {
            store.free_plane(p_img[c]);
        }
        Ok(p_argb)
    })();
    match res {
        Ok(p_argb) => {
            r.argb_plane = p_argb;
            sum.push_str("最大值合成完成 (线性域), 已做末端调色\n");
            if opt.trail_growth {
                if r.growth_plane >= 0 {
                    sum.push_str(&format!("星轨生长视频数据: 已记录 ({} 帧增长帧号 + 首帧底图)\n", n));
                } else {
                    sum.push_str("星轨生长视频数据: 未记录 (帧数不足)\n");
                }
            }
            if input_diag.invalid_samples > 0 {
                sum.push_str(&format!(
                    "星轨输入保护: 已将 {} 个 NaN/Infinity 样本按 0 忽略\n",
                    input_diag.invalid_samples
                ));
            } else {
                sum.push_str("星轨输入检查: 所有参与累积的样本均为有限值\n");
            }
            sum.push_str(&format!(
                "星轨输入范围诊断: 负值样本 {} · 大于 1.0 的有限样本 {} · 有限非负最大值 {:.6}\n",
                input_diag.negative_samples,
                input_diag.above_one_samples,
                input_diag.max_finite_sample
            ));
            sum.push_str(&enhance_summary(opt.enhance_mode));
            sum.push_str("色彩处理: 高光保色调性 + 色度降噪 (仅调性成品)\n");
            if opt.export_float {
                sum.push_str("16 位导出: 线性最大值合成 (调性映射前)\n");
            }
            sum.push_str(&format!(
                "临时文件峰值: 约 {} MB (带式存储, 保存后自动清理)\n",
                store.peak_bytes() >> 20
            ));
            r.store_peak_bytes = store.peak_bytes();
            r.phase_decode = t_decode;
            r.phase_export = t_export;
            r.phase_total = t_start.elapsed().as_secs_f64();
            r.phase_trails = true;
            r.store = Some(store);
            r.summary = sum;
            Ok(r)
        }
        Err(e) => {
            store.close();
            Err(e)
        }
    }
}
