"""Synthetic ground-truth sequences (deep sky / nightscape / meteor / star trails) as planar-RGB FITS."""
import numpy as np, sys, json, os, math
W,H=640,480
def write_fits(path, rgb):  # rgb: (3,H,W) float32, ADU scale
    cards=["SIMPLE  =                    T","BITPIX  =                  -32","NAXIS   =                    3",
           f"NAXIS1  = {W:>20d}",f"NAXIS2  = {H:>20d}","NAXIS3  =                    3","ROWORDER= 'TOP-DOWN'","END"]
    hdr="".join(c.ljust(80) for c in cards); hdr=hdr.ljust((len(hdr)+2879)//2880*2880)
    data=rgb.astype('>f4').tobytes(); data+=b'\0'*(-len(data)%2880)
    open(path,'wb').write(hdr.encode('ascii')+data)
def stars(rng,n,margin=20,ymax=H):
    x=rng.uniform(margin,W-margin,n); y=rng.uniform(margin,ymax-margin,n)
    flux=10**rng.uniform(3.0,4.7,n)   # integrated ADU
    col=rng.uniform(0.7,1.3,(n,3)); col/=col.mean(1,keepdims=True)
    return x,y,flux,col
def render_stars(x,y,flux,col,sigma,mask_y=None):
    img=np.zeros((3,H,W),np.float32); yy,xx=np.mgrid[0:H,0:W]
    for i in range(len(x)):
        if not(-10<x[i]<W+10 and -10<y[i]<H+10): continue
        x0,x1=int(max(0,x[i]-6*sigma)),int(min(W,x[i]+6*sigma+2)); y0,y1=int(max(0,y[i]-6*sigma)),int(min(H,y[i]+6*sigma+2))
        if x1<=x0 or y1<=y0: continue
        gx=np.exp(-((xx[y0:y1,x0:x1]+.5-x[i])**2+(yy[y0:y1,x0:x1]+.5-y[i])**2)/(2*sigma**2))/(2*np.pi*sigma**2)
        for c in range(3): img[c,y0:y1,x0:x1]+=flux[i]*col[i,c]*gx
    return img
def xf(x,y,ang,tx,ty,cx=W/2,cy=H/2):
    c,s=math.cos(ang),math.sin(ang); dx,dy=x-cx,y-cy
    return c*dx-s*dy+cx+tx, s*dx+c*dy+cy+ty
def noisy(rng,truth,gain=2.0,read=6.0):
    # ADU with Poisson (e-=ADU*gain) + read noise
    e=np.maximum(truth,0)*gain; return (rng.poisson(e)/gain+rng.normal(0,read/gain,truth.shape)).astype(np.float32)
def build(kind,N,out,seed=7):
    rng=np.random.default_rng(seed); os.makedirs(out,exist_ok=True)
    x,y,fl,col=stars(rng,260 if kind!='trails' else 90, ymax=H if kind in('deep','meteor','trails') else int(H*0.62))
    sky=np.zeros((3,H,W),np.float32); yy,xx=np.mgrid[0:H,0:W]
    bg=np.array([700,780,950],np.float32)[:,None,None]*(1+0.15*(yy/H))[None]  # mild gradient
    ground=None
    if kind=='land':
        hz=(H*0.64+18*np.sin(xx/70.0)).astype(np.float32); gmask=(yy>hz)
        tex=rng.normal(0,1,(H,W)).astype(np.float32)
        import cv2; tex=cv2.GaussianBlur(tex,(0,0),2.2)*60
        ground=(np.stack([260+tex,240+tex,200+tex])*gmask[None]).astype(np.float32); ground_mask=gmask
        # sky clipped at horizon
    gal=None
    if kind=='deep':   # faint extended galaxy, rotated ellipse
        gx,gy=W*0.55,H*0.45
        def gal_at(ang,tx,ty):
            u,v=xf(xx+.5,yy+.5,-ang,-tx,-ty); return u,v
    meteors={}
    if kind=='meteor':
        for f,(x0,y0,x1,y1,pk) in {6:(80,100,330,230,9000),7:(400,60,590,380,7000),13:(150,380,560,300,8000)}.items(): meteors[f]=(x0,y0,x1,y1,pk)
    truth_path=[]
    ang_total=math.radians(0.9) if kind!='trails' else math.radians(6.0)
    for f in range(N):
        t=f/(N-1); ang=ang_total*(t-0.5)*2*0.5; tx,ty=1.2*(f-N/2)+rng.normal(0,.25),0.7*(f-N/2)+rng.normal(0,.25)
        if kind=='trails': tx,ty=0,0
        xs,ys=xf(x,y,ang,tx,ty); st=render_stars(xs,ys,fl,col,1.7)
        frame=st+bg
        if kind=='deep':
            u,v=gal_at(ang,tx,ty); r2=((u-W*.55)*np.cos(.6)+(v-H*.45)*np.sin(.6))**2/90**2+(-(u-W*.55)*np.sin(.6)+(v-H*.45)*np.cos(.6))**2/36**2
            frame=frame+(np.array([1,.9,.7],np.float32)[:,None,None]*140*np.exp(-r2/2)[None])
            if f in(4,11): # satellite trail
                for k in range(500):
                    p=k/499; sx,sy=60+520*p,40+(30+f*8)*p+300*p; 
                    if 0<=int(sy)<H and 0<=int(sx)<W: frame[:,int(sy),int(sx)]+=600
        if kind=='land':
            frame=np.where(ground_mask[None],ground*1.0,frame)  # ground static; sky stars clipped
            frame=frame+0*bg
        if f in meteors:
            x0,y0,x1,y1,pk=meteors[f]; n=int(math.hypot(x1-x0,y1-y0)*2)
            for k in range(n):
                p=k/(n-1); mx,my=x0+(x1-x0)*p,y0+(y1-y0)*p; amp=pk*(0.3+0.7*math.sin(math.pi*p))/8
                x_,y_=int(mx),int(my)
                for dx in(-1,0,1):
                    for dy in(-1,0,1):
                        if 0<=x_+dx<W and 0<=y_+dy<H: frame[:,y_+dy,x_+dx]+=amp*np.exp(-(dx*dx+dy*dy)/1.2)*np.array([1,.95,.9])
        # fixed hot pixels (same position all frames)
        hr=np.random.default_rng(99); hx,hy=hr.integers(0,W,40),hr.integers(0,H,40)
        frame[:,hy,hx]+=hr.uniform(2000,6000,40)[None]
        write_fits(f"{out}/f{f:03d}.fits", noisy(rng,frame))
        truth_path.append(dict(f=f,ang=ang,tx=tx,ty=ty))
    # ground truth: noise-free aligned scene in reference (frame 0) coordinates
    ang0,tx0,ty0=truth_path[0]['ang'],truth_path[0]['tx'],truth_path[0]['ty']
    xs,ys=xf(x,y,ang0,tx0,ty0)
    json.dump(dict(kind=kind,N=N,stars=dict(x=xs.tolist(),y=ys.tolist(),flux=fl.tolist()),path=truth_path,
                   meteors={str(k):v for k,v in meteors.items()}),open(f"{out}/truth.json",'w'))
    np.save(f"{out}/bg.npy",bg)
if __name__=="__main__":
    for kind in ['deep','land','meteor','trails']: build(kind,20,f"seq_{kind}")
