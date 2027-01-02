import subprocess, sys, os, glob, json, time
B=os.getcwd(); CLI=os.environ.get("SFCLI") or os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)),"..","..","rust","target","release","sfcli"))
def run(kind,tag,mode,extra):
    out=f"{B}/out/{kind}_{tag}"; os.makedirs(out,exist_ok=True); os.makedirs(f"{B}/tmp",exist_ok=True)
    lines=["job=stack",f"mode={mode}",f"out_prefix={out}/r",f"temp_dir={B}/tmp","threads=4","selfcheck=0","export_float=1"]+[f"{k}={v}" for k,v in extra.items()]
    lines+= [f"frame=fits:{p}" for p in sorted(glob.glob(f"{B}/seq_{kind}/f*.fits"))]
    open(f"{out}/spec","w").write("\n".join(lines)+"\n")
    t=time.time(); p=subprocess.run([CLI,"run",f"{out}/spec",f"{out}/result.txt"],capture_output=True,text=True); dt=time.time()-t
    return out,dt,p.returncode
RAW=dict(denoise_level=0,gradient_level=0,remove_gradient=0,sky_flatten=0,enhance=0,mw=0,chroma_manage=0,purity=0,spike_clean=0,hot_filter=0)
PLAN=[("deep",1),("land",0),("meteor",3),("trails",2)]
def run_all():
    os.makedirs(f"{B}/out",exist_ok=True); res={}
    for kind,mode in PLAN:
        for tag,extra in (("default",{}),("minimal",RAW)):
            out,dt,rc=run(kind,tag,mode,extra); res[f"{kind}_{tag}"]=dict(out=out,sec=round(dt,2),rc=rc)
            print(kind,tag,"rc",rc,f"{dt:.1f}s",flush=True)
    json.dump(res,open(f"{B}/out/runs.json","w"))
    return res
if __name__=="__main__":
    run_all()
