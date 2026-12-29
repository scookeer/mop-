#!/usr/bin/env python3
"""CI 合成小样本: 640x480x12 星空+1 流星, 确定性种子。"""
import numpy as np, os
rng=np.random.default_rng(42); W,H=640,480
os.makedirs("runs/synth",exist_ok=True); os.makedirs("runs/synth/tmp",exist_ok=True)
stars=[(rng.uniform(20,W-20),rng.uniform(20,380),rng.uniform(30,180),rng.uniform(0.9,1.6)) for _ in range(300)]
for fi in range(12):
 img=np.zeros((H,W,3),np.float32); yy=np.linspace(0,1,H)[:,None]
 img[:,:,0]=15+15*yy; img[:,:,1]=20+18*yy; img[:,:,2]=30+22*yy
 for x,y,p,s in stars:
  xi,yi=int(x+0.2*fi),int(y)
  if 5<xi<W-5 and 5<yi<H-5:
   g=np.exp(-((np.arange(-4,5)[None,:]**2+np.arange(-4,5)[:,None]**2)/(2*s*s)))
   img[yi-4:yi+5,xi-4:xi+5]+=(p*g)[:,:,None]
 img+=rng.normal(0,2.0,img.shape)
 if fi==5:
  for t in range(200):
   x=int(100+t*0.9); y=int(80+t*0.45); v=90*np.sin(np.pi*t/200)**0.7
   for d in range(-2,3): img[y+d,x]+=v*np.exp(-d*d/2)
 a=np.clip(img,0,255).astype(np.uint32)
 ((255<<24)|(a[:,:,0]<<16)|(a[:,:,1]<<8)|a[:,:,2]).astype('<u4').tofile(f"runs/synth/f{fi}.argb")
lines=["job=stack","engine=linear","mode=0","ground_denoise=0","remove_gradient=1","meteor=1","purity=1","enhance=1","mw=1","sky_flatten=1","export_float=1","horizon_offset=0.0","gradient_level=1","denoise_level=1",f"width={W}",f"height={H}","out_prefix=runs/synth/out","temp_dir=runs/synth/tmp"]+[f"frame=argb:runs/synth/f{i}.argb" for i in range(12)]
open("runs/synth/spec.txt","w").write("\n".join(lines)+"\n")
print("sample generated")
