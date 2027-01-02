#!/usr/bin/env python3
"""合成序列对标回归 (深空/地景/流星/星轨)。

用法 (在一个空工作目录里运行, 不会改动源码):
    cargo build --release --features devtools --bins --manifest-path rust/Cargo.toml
    mkdir -p /tmp/sfbench && cd /tmp/sfbench && python3 <repo>/tools/synthetic_bench/check.py
环境变量 SFCLI 可指定 sfcli 路径。产物: out/eval.json。任何断言失败返回非零。
依赖: numpy, opencv-python。真实 RAW/JPG 数据集不在此范围 (见 benchmarks/datasets.json)。
"""
import os, sys, json
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gen, run, evaluate
for kind in ["deep", "land", "meteor", "trails"]:
    if not os.path.isdir(f"seq_{kind}"): gen.build(kind, 20, f"seq_{kind}")
runs = run.run_all()
assert all(v["rc"] == 0 for v in runs.values()), "engine run failed"
res = evaluate.main()
def row(kind, name): return next(r for r in res[kind]["rows"] if r["name"] == name)
fail = []
def need(ok, msg):
    if not ok: fail.append(msg)
# 深空: 最小配置应与已知变换的 σ 截断均值同一水平
d, o = row("deep", "StarStack minimal"), row("deep", "oracle: known-warp sigma-clip(3σ)")
need(d["noise"] <= o["noise"] * 1.25, f"deep noise {d['noise']} vs oracle {o['noise']}")
need(d["cen_err_px"] <= max(0.25, o["cen_err_px"] + 0.08), f"deep centroid {d['cen_err_px']}")
need(0.93 <= d["flux_ratio"] <= 1.08, f"deep flux ratio {d['flux_ratio']}")
need(d["fwhm"] <= o["fwhm"] * 1.15, f"deep fwhm {d['fwhm']} vs {o['fwhm']}")
# 流星: 三条流星在关闭纯净处理的配置下也必须保留 (>= 单帧峰值的 50%)
mt = res["meteor"]["extra"]
single = mt["oracle max"]
for tag in ("minimal", "default"):
    for i, (v, s) in enumerate(zip(mt[tag], single)):
        need(v >= 0.5 * s, f"meteor {tag} #{i+1}: {v} < 50% of {s}")
# 星轨: 与未对齐逐像素最大值一致
for tag in ("minimal", "default"):
    t = row("trails", f"StarStack {tag} vs raw max")
    need(t["corr"] > 0.999 and abs(t["gain"] - 1) < 0.02, f"trails {tag}: {t}")
# 地景: 开启 ground_denoise 的地面应接近多帧均值 (见 evaluate 额外项)
print("\nFAIL:" if fail else "\nALL CHECKS PASSED", *fail, sep="\n  ")
sys.exit(1 if fail else 0)
