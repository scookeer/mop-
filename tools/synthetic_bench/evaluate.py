import sys,os; sys.path.insert(0,os.path.dirname(os.path.abspath(__file__)))
from analyze import *
import warnings; warnings.filterwarnings("ignore")
SC=4096.0/65535.0   # engine plane: u16 = linear(white=1)*4096 ; seq ADU/65535 -> same domain *4096
def eng(prefix): return np.stack([np.fromfile(f"{prefix}.lin16{c}",dtype='<u2').astype(np.float32).reshape(H,W) for c in "rgb"])/4096.0*65535.0  # back to ADU
def report(name,img,truth,ref_img=None):
    sm=star_metrics(img,truth); n=bg_noise(img,truth)
    d=dict(name=name,noise=round(n,2),n_stars=int(len(sm['ratio'])),
        cen_err_px=round(float(np.median(np.hypot(sm['dx'],sm['dy']))),3) if len(sm['dx']) else None,
        flux_ratio=round(float(np.median(sm['ratio'])),3) if len(sm['dx']) else None,
        fwhm=round(float(np.median(sm['fwhm'])),2) if len(sm['dx']) else None)
    if ref_img is not None:
        m=np.isfinite(ref_img).all(0)&np.isfinite(img).all(0); m[:30]=m[-30:]=False; m[:,:30]=m[:,-30:]=False
        a=img[:, m].ravel(); b=ref_img[:, m].ravel(); A=np.c_[b,np.ones_like(b)]; g,o=np.linalg.lstsq(A,a,rcond=None)[0]
        d['gain_vs_oracle']=round(float(g),3); d['rms_resid']=round(float(np.sqrt(np.mean((a-(g*b+o))**2))),2)
    return d
def line_excess(img,pts,truth_path):
    lum=img.mean(0); out=[]
    for (x0,y0,x1,y1),f in pts:
        p=truth_path[f]; q0=truth_path[0]
        def to0(x,y):
            wx,wy=xf_inv(x,y,p['ang'],p['tx'],p['ty']); return xf(wx,wy,q0['ang'],q0['tx'],q0['ty'])
        a=to0(x0,y0); b=to0(x1,y1); n=int(math.hypot(b[0]-a[0],b[1]-a[1]))
        vals=[];bgs=[]
        for k in range(int(n*0.2),int(n*0.8)):
            t=k/n; x=a[0]+(b[0]-a[0])*t; y=a[1]+(b[1]-a[1])*t; xi,yi=int(x),int(y)
            if not(8<=xi<W-8 and 8<=yi<H-8): continue
            vals.append(lum[yi-1:yi+2,xi-1:xi+2].max()); bgs.append(np.median(lum[yi-8:yi+9,xi-8:xi+9]))
        out.append(float(np.median(np.array(vals)-np.array(bgs))))
    return out
def main():
    allres={}
    for kind in ["deep","land","meteor","trails"]:
        truth=json.load(open(f"seq_{kind}/truth.json")); seq=load_seq(kind); o=oracle_warp(seq,truth)
        rows=[]; extra={}
        rows.append(report("single frame (no stacking)",seq[0],truth))
        if kind in("deep","land","meteor"):
            mean=np.nanmean(o,0); med=np.nanmedian(o,0); sc=sigma_clip_mean(o)
            rows.append(report("oracle: known-warp mean",mean,truth)); rows.append(report("oracle: known-warp median",med,truth)); rows.append(report("oracle: known-warp sigma-clip(3σ)",sc,truth))
            ref=sc
        else:
            ref=np.max(seq,0); 
        engs={tag:eng(f"out/{kind}_{tag}/r") for tag in("minimal","default")}
        if kind!="trails":
            for tag,e in engs.items(): rows.append(report(f"StarStack {tag}",e,truth,ref))
        if kind=="land":
            hz=int(H*0.64+18*np.sin(np.arange(W)/70.0).max())  # below this everything is ground
            ground_ideal=np.mean(seq,0); gm=np.zeros((H,W),bool); gm[int(H*0.64+20):,:]=True
            lap=lambda im:float(cv2.Laplacian(im.mean(0).astype(np.float32),cv2.CV_32F)[gm].var())
            gt=ground_ideal; ex={}
            for tag,e in list(engs.items())+[("oracle sky-warp mean",np.nanmean(o,0)),("ideal static mean",gt)]:
                ex[tag]=dict(ground_rmse_vs_static_mean=round(float(np.sqrt(np.mean((e[:,gm]-gt[:,gm])**2))),2),ground_laplacian_var=round(lap(e),1))
            sk=np.zeros((H,W),bool); sk[30:int(H*0.64-25),30:-30]=True
            for tag,e in engs.items():
                hp=e[0]-cv2.GaussianBlur(e[0],(0,0),6); ex[tag]['sky_noise']=round(float(1.4826*np.median(np.abs(hp[sk]-np.median(hp[sk])))),2)
            extra=ex
        if kind=="meteor":
            pts=[((80,100,330,230),6),((400,60,590,380),7),((150,380,560,300),13)]
            ex={"truth_peak_amp":[round(9000*0.3/8*1.0,0)]}
            for tag,e in list(engs.items())+[("oracle mean",np.nanmean(o,0)),("oracle median",np.nanmedian(o,0)),("oracle sigma-clip",sigma_clip_mean(o)),("oracle max",np.nanmax(o,0)),("single frame w/ meteor",None)]:
                if e is None:
                    e=np.zeros((3,H,W),np.float32)
                    e=oracle_warp(seq[[6]],dict(path=[truth['path'][6]]*1,stars=truth['stars']))[0] if False else seq[6]
                    ex[tag]=[round(v,1) for v in line_excess(seq[6],[pts[0]],[truth['path'][6]]*20)] ; continue
                ex[tag]=[round(v,1) for v in line_excess(e,pts,truth['path'])]
            extra=ex
        if kind=="trails":
            for tag,e in engs.items():
                m=np.isfinite(e).all(0)&np.isfinite(ref).all(0); m[:20]=m[-20:]=False; m[:,:20]=m[:,-20:]=False
                a=e[:,m].ravel(); b=ref[:,m].ravel(); A=np.c_[b,np.ones_like(b)]; g,off=np.linalg.lstsq(A,a,rcond=None)[0]
                corr=float(np.corrcoef(a,b)[0,1]); rows.append(dict(name=f"StarStack {tag} vs raw max",gain=round(float(g),3),offset=round(float(off),1),corr=round(corr,4),rms=round(float(np.sqrt(np.mean((a-(g*b+off))**2))),2)))
        allres[kind]=dict(rows=rows,extra=extra)
        print("\n==",kind)
        for r in rows: print(r)
        if extra: print("EXTRA",extra)
    os.makedirs("out",exist_ok=True); json.dump(allres,open("out/eval.json","w"),indent=1)
    return allres
if __name__=='__main__':
    main()
