import numpy as np, json, glob, math, cv2, sys, os
sys.path.insert(0,os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)),".."))); import fits_reference as fr
W,H=640,480
def load_f16(prefix):
    return np.stack([np.fromfile(f"{prefix}.lin16{c}",dtype='<f2').astype(np.float32).reshape(H,W) for c in "rgb"])
def load_seq(kind):
    return np.stack([np.transpose(fr.read_fits_primary(p)[0],(2,0,1)).astype(np.float32) for p in sorted(glob.glob(f'seq_{kind}/f*.fits'))])
def xf(x,y,ang,tx,ty,cx=W/2,cy=H/2):
    c,s=math.cos(ang),math.sin(ang); dx,dy=x-cx,y-cy; return c*dx-s*dy+cx+tx, s*dx+c*dy+cy+ty
def xf_inv(x,y,ang,tx,ty,cx=W/2,cy=H/2):
    c,s=math.cos(ang),math.sin(ang); dx,dy=x-cx-tx,y-cy-ty; return c*dx+s*dy+cx, -s*dx+c*dy+cy
def oracle_warp(frames,truth):
    yy,xx=np.mgrid[0:H,0:W].astype(np.float64); ex,ey=xx+.5,yy+.5
    p0=truth['path'][0]; wx,wy=xf_inv(ex,ey,p0['ang'],p0['tx'],p0['ty'])
    out=[]
    for fr_,p in zip(frames,truth['path']):
        sx,sy=xf(wx,wy,p['ang'],p['tx'],p['ty'])
        m1=(sx-.5).astype(np.float32); m2=(sy-.5).astype(np.float32)
        out.append(np.stack([cv2.remap(fr_[c],m1,m2,cv2.INTER_CUBIC,borderMode=cv2.BORDER_CONSTANT,borderValue=np.nan) for c in range(3)]))
    return np.stack(out)
def sigma_clip_mean(a,k=3.0,it=3):
    a=a.copy()
    for _ in range(it):
        med=np.nanmedian(a,0); sd=1.4826*np.nanmedian(np.abs(a-med),0)+1e-6
        a=np.where(np.abs(a-med)>k*sd,np.nan,a)
    return np.nanmean(a,0)
def star_metrics(img,truth,min_flux=4000,sep=14):
    xs,ys,fl=np.array(truth['stars']['x']),np.array(truth['stars']['y']),np.array(truth['stars']['flux'])
    lum=img.mean(0); res=dict(dx=[],dy=[],ratio=[],fwhm=[])
    for i in range(len(xs)):
        if fl[i]<min_flux or not(25<xs[i]<W-25 and 25<ys[i]<H-25): continue
        d=np.hypot(xs-xs[i],ys-ys[i]); d[i]=1e9
        if d.min()<sep: continue
        x0,y0=int(xs[i]),int(ys[i]); R=9
        patch=lum[y0-R:y0+R+1,x0-R:x0+R+1]; ring=np.r_[patch[0],patch[-1],patch[:,0],patch[:,-1]]; b=np.median(ring)
        p=np.clip(patch-b,0,None); yy,xx=np.mgrid[-R:R+1,-R:R+1]
        s=p.sum()
        if s<=0: continue
        cx=(p*(xx+x0+.5)).sum()/s; cy=(p*(yy+y0+.5)).sum()/s
        res['dx'].append(cx-xs[i]); res['dy'].append(cy-ys[i]); res['ratio'].append(s/fl[i])
        var=(p*((xx+x0+.5-cx)**2+(yy+y0+.5-cy)**2)).sum()/s/2  # sigma^2
        res['fwhm'].append(2.355*math.sqrt(max(var,1e-6)))
    return {k:np.array(v) for k,v in res.items()}
def bg_noise(img,truth,pad=12):
    m=np.ones((H,W),bool)
    for x,y in zip(truth['stars']['x'],truth['stars']['y']):
        m[max(0,int(y)-pad):int(y)+pad,max(0,int(x)-pad):int(x)+pad]=False
    m[:20]=m[-20:]=False; m[:,:20]=m[:,-20:]=False
    out=[]
    for c in range(3):
        v=img[c][m]; v=v[np.isfinite(v)]
        # local high-pass to ignore smooth gradient
        hp=img[c]-cv2.GaussianBlur(np.nan_to_num(img[c]),(0,0),6); out.append(1.4826*np.median(np.abs(hp[m]-np.median(hp[m]))))
    return float(np.mean(out))


def eng(prefix): return np.stack([np.fromfile(f'{prefix}.lin16{c}',dtype='<u2').astype(np.float32).reshape(H,W) for c in 'rgb'])/4096.0*65535.0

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

