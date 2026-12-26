//! sfcli: 主机端测试/基准工装 (与引擎共用同一份代码)。
//! 子命令:
//!   decode-check <dng> <bayer.bin>   — Bayer 解码逐像素比对
//!   probe <dng>                      — 打印探测结果

use std::process::exit;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: sfcli <cmd> ...");
        exit(2);
    }
    // 测量取消响应用: 到时置取消标志。
    if let Some(ms) = std::env::var("SF_CANCEL_AFTER_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            eprintln!("request cancel");
            let t = std::time::Instant::now();
            sfengine::progress::request_abort();
            loop {
                std::thread::sleep(std::time::Duration::from_millis(20));
                eprint!("\r{:.2}s ", t.elapsed().as_secs_f64());
            }
        });
    }
    match args[1].as_str() {
        "decode-check" => {
            let d = std::fs::read(&args[2]).expect("read dng");
            let p = sfengine::dng::probe(&d);
            println!(
                "probe: supported={} reason={:?} size={}x{} disp={}x{} ori={} comp={} bps={} nf={} prec={} white={} black00={}",
                p.supported,
                p.reason,
                p.width,
                p.height,
                p.display_width,
                p.display_height,
                p.orientation,
                p.compression,
                p.bits_per_sample,
                p.ljpeg_nf,
                p.ljpeg_prec,
                p.white_level,
                p.black[0][0]
            );
            if !p.supported {
                exit(1);
            }
            let t0 = std::time::Instant::now();
            let bayer = sfengine::dng::decode_bayer(&d, &p).expect("decode");
            let secs = t0.elapsed().as_secs_f64();
            let refb = std::fs::read(&args[3]).expect("read ref");
            let n = (p.width * p.height) as usize;
            let mut mismatch = 0i64;
            for i in 0..n {
                let a = bayer[i] as i32;
                let b = (refb[2 * i] as i32) | ((refb[2 * i + 1] as i32) << 8);
                if a != b {
                    mismatch += 1;
                }
            }
            println!("decode time {:.2}s, pixels={} mismatch={}", secs, n, mismatch);
            if mismatch != 0 {
                exit(1);
            }
        }
        "probe" => {
            let d = std::fs::read(&args[2]).expect("read dng");
            let p = sfengine::dng::probe(&d);
            println!("{:?}", p);
        }
        #[cfg(feature = "devtools")]
        "gates-late" => {
            std::process::exit(sfengine::gates::run_late(&args[2..]));
        }
        #[cfg(feature = "devtools")]
        "gates" => {
            std::process::exit(sfengine::gates::run(&args[2..]));
        }
        #[cfg(feature = "devtools")]
        "spikefix" => {
            std::process::exit(sfengine::gates::spikefix(&args[2], &args[3]));
        }
        #[cfg(feature = "devtools")]
        "mwprobe" => {
            std::process::exit(sfengine::gates::mwprobe(&args[2..]));
        }
        #[cfg(feature = "devtools")]
        "fix4" => {
            std::process::exit(sfengine::gates::fix4(&args[2], &args[3]));
        }
        #[cfg(not(feature = "devtools"))]
        "gates-late" | "gates" | "spikefix" | "mwprobe" | "fix4" => {
            eprintln!("该子命令属于开发工具, 请加 --features devtools 重新构建 sfcli");
            std::process::exit(2);
        }
        #[cfg(feature = "camraw")]
        "raw-check" => {
            // raw-check <file> [dump_bayer_u16le.bin]
            use sfengine::camraw;
            let path = std::path::Path::new(&args[2]);
            println!("libraw_version={}", camraw::libraw_version());
            println!("rss_kb_before={}", sfengine::job::rss_kb());
            let t0 = std::time::Instant::now();
            let meta = match camraw::probe(path) {
                Ok(m) => m,
                Err(e) => {
                    println!("probe_ok=0");
                    println!("error={}", e);
                    exit(1);
                }
            };
            println!("probe_secs={:.3}", t0.elapsed().as_secs_f64());
            println!("probe_ok=1");
            println!("make={} model={}", meta.make, meta.model);
            println!(
                "raw_size={}x{} visible={}x{} margin={},{} flip={} colors={} bps={} dng_version={}",
                meta.raw_width, meta.raw_height, meta.width, meta.height,
                meta.left_margin, meta.top_margin, meta.flip, meta.colors,
                meta.raw_bps, meta.dng_version
            );
            println!(
                "xtrans={} foveon={} cdesc={} color2x2={:?} unpack={}",
                meta.xtrans as i32, meta.is_foveon as i32, meta.cdesc,
                meta.color2x2, meta.unpack_name
            );
            println!(
                "black={} cblack={:?} maximum={} data_maximum={} linear_max={:?}",
                meta.black, meta.cblack, meta.maximum, meta.data_maximum, meta.linear_max
            );
            println!("cam_mul={:?} pre_mul={:?}", meta.cam_mul, meta.pre_mul);
            println!("cam_xyz={:?}", meta.cam_xyz);
            println!("rgb_cam={:?}", meta.rgb_cam);
            match camraw::meta_to_probe(&meta) {
                Ok(p) => println!(
                    "pipeline_probe=ok cfa={:?} black2x2={:?} white={} neutral={:?} ori={}",
                    p.cfa_ch, p.black, p.white_level, p.neutral, p.orientation
                ),
                Err(e) => println!("pipeline_probe=reject {}", e),
            }
            let t1 = std::time::Instant::now();
            match camraw::decode(path) {
                Ok((dmeta, kind, bayer)) => {
                    println!("decode_secs={:.3}", t1.elapsed().as_secs_f64());
                    println!("kind={} {}", kind, camraw::kind_name(kind));
                    println!(
                        "decoded_black={} decoded_cblack={:?} decoded_maximum={} dng_black={} fuji_black={:?}",
                        dmeta.black, dmeta.cblack, dmeta.maximum, dmeta.dng_black, dmeta.fuji_black
                    );
                    println!(
                        "border_black={:?} border_black_all={} border_count={} effective_black={}",
                        dmeta.border_black, dmeta.border_black_all, dmeta.border_count,
                        camraw::effective_black(&dmeta)
                    );
                    match camraw::meta_to_probe(&dmeta) {
                        Ok(p) => println!(
                            "decoded_pipeline_probe=ok black2x2={:?} white={} neutral={:?}",
                            p.black, p.white_level, p.neutral
                        ),
                        Err(e) => println!("decoded_pipeline_probe=reject {}", e),
                    }
                    println!("rss_kb_after={}", sfengine::job::rss_kb());
                    if kind == 0 && !bayer.is_empty() {
                        let (mut mn, mut mx, mut sum) = (u16::MAX, 0u16, 0f64);
                        for &v in &bayer {
                            mn = mn.min(v);
                            mx = mx.max(v);
                            sum += v as f64;
                        }
                        println!(
                            "bayer_n={} min={} max={} mean={:.2}",
                            bayer.len(), mn, mx, sum / bayer.len() as f64
                        );
                        if args.len() > 3 {
                            let mut bytes = Vec::with_capacity(bayer.len() * 2);
                            for v in &bayer {
                                bytes.extend_from_slice(&v.to_le_bytes());
                            }
                            std::fs::write(&args[3], bytes).expect("write dump");
                            println!("dump={}", args[3]);
                        }
                    }
                }
                Err(e) => {
                    println!("decode_secs={:.3}", t1.elapsed().as_secs_f64());
                    println!("decode_ok=0");
                    println!("error={}", e);
                    println!("rss_kb_after={}", sfengine::job::rss_kb());
                    exit(1);
                }
            }
        }
        #[cfg(not(feature = "camraw"))]
        "raw-check" => {
            eprintln!("raw-check 需 --features camraw 构建");
            exit(2);
        }
        #[cfg(feature = "camraw")]
        "raw-decode-multi" => {
            // raw-decode-multi <file> <threads>: 并发请求解码同一文件,
            // 验收解码串行锁下峰值 RSS 不随线程数叠加 (HE 内存阻塞项)。
            use sfengine::camraw;
            let path = std::path::PathBuf::from(&args[2]);
            let n: usize = args[3].parse().unwrap_or(4);
            let t0 = std::time::Instant::now();
            let handles: Vec<_> = (0..n)
                .map(|_| {
                    let path = path.clone();
                    std::thread::spawn(move || {
                        let (meta, kind, bayer) = camraw::decode(&path).expect("decode");
                        (meta.model, kind, bayer.len())
                    })
                })
                .collect();
            for h in handles {
                let (model, kind, len) = h.join().expect("join");
                println!("decoded model={} kind={} bayer_n={}", model, kind, len);
            }
            println!("threads={} secs={:.3}", n, t0.elapsed().as_secs_f64());
            println!("rss_kb_after={}", sfengine::job::rss_kb());
            if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
                for line in status.lines() {
                    if line.starts_with("VmHWM") {
                        println!("vmhwm={}", line.split_whitespace().nth(1).unwrap_or(""));
                    }
                }
            }
        }
        #[cfg(not(feature = "camraw"))]
        "raw-decode-multi" => {
            eprintln!("raw-decode-multi 需 --features camraw 构建");
            exit(2);
        }
        "dump-linear" => {
            // dump-linear <fits|tiff> <file> <out.bin>: 解码整帧为
            // f32 LE 三平面 (R,G,B 顺序) + 打印 describe/尺寸/均值,
            // 供主机校验输入解码与外部工具逐像素对照。
            let kind = args[2].as_str();
            let path = std::path::Path::new(&args[3]);
            let (w, h, describe, r, g, b, m) = match kind {
                "fits" => {
                    let mut st = sfengine::fits::FitsStream::open(path).expect("open fits");
                    let (w, h) = (st.width, st.height);
                    let n = w * h;
                    let (mut r, mut g, mut b, mut m) =
                        (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0u8; n]);
                    if st.bayer.is_some() {
                        // 走帧源去马赛克路径
                        let mut src = sfengine::linear::FitsLinSource::new(vec![path.to_path_buf()])
                            .expect("fits source");
                        use sfengine::linear::LinearSource;
                        src.begin_frame(0).expect("begin");
                        src.read_band_with_mask(0, h as i32, &mut r, &mut g, &mut b, &mut m)
                            .expect("read band");
                        src.end_frame();
                    } else {
                        st.read_band_planes(0, h, &mut r, &mut g, &mut b, &mut m).expect("read");
                        let scale = st.engine_scale().expect("scale");
                        for p in [&mut r, &mut g, &mut b] {
                            for v in p.iter_mut() { *v *= scale; }
                        }
                    }
                    (w, h, st.describe(), r, g, b, m)
                }
                "tiff" => {
                    // 可选第 5 参数口径 auto|linear|srgb (手动覆盖校验)
                    let domain = args.get(5)
                        .map(|v| sfengine::tiff::TiffDomain::parse(v).expect("tiff domain"))
                        .unwrap_or(sfengine::tiff::TiffDomain::Auto);
                    let mut st = sfengine::tiff::TiffStream::open_with_domain(path, domain)
                        .expect("open tiff");
                    let (w, h) = (st.width, st.height);
                    let n = w * h;
                    let (mut r, mut g, mut b, mut m) =
                        (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0u8; n]);
                    st.read_band_planes(0, h, &mut r, &mut g, &mut b, &mut m).expect("read");
                    (w, h, st.describe(), r, g, b, m)
                }
                other => {
                    eprintln!("dump-linear kind 须为 fits|tiff, 实际 {}", other);
                    exit(2);
                }
            };
            let n = w * h;
            let mut out = Vec::with_capacity(n * 12);
            for p in [&r, &g, &b] {
                for v in p.iter() {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            std::fs::write(&args[4], &out).expect("write dump");
            let mean = |p: &[f32]| {
                let (mut s, mut c) = (0f64, 0usize);
                for (i, v) in p.iter().enumerate() {
                    if m[i] == 1 && v.is_finite() { s += *v as f64; c += 1; }
                }
                if c > 0 { s / c as f64 } else { f64::NAN }
            };
            let valid = m.iter().filter(|v| **v == 1).count();
            println!("describe={} size={}x{} valid={}/{} mean_r={:.8} mean_g={:.8} mean_b={:.8}",
                describe, w, h, valid, n, mean(&r), mean(&g), mean(&b));
            println!("rss_kb_after={}", sfengine::job::rss_kb());
        }
        "run" => {
            // run <spec> <result>: 执行任务规格 (与 JNI 同一入口)
            let mut prog = |done: i32, total: i32, text: &str| {
                eprintln!("[{}/{}] {}", done, total, text);
            };
            let rc = sfengine::job::run_job(
                std::path::Path::new(&args[2]),
                std::path::Path::new(&args[3]),
                &mut prog,
            );
            exit(rc);
        }
        _ => {
            eprintln!("unknown cmd {}", args[1]);
            exit(2);
        }
    }
}
