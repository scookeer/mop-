#!/usr/bin/env python3
"""锚点回归: CI 合成锚阻断; 镇安 base/synth 本地门 (runs 存在才查)。"""
import hashlib,sys,os
CI={"synth":("141200c05a97e9307d4a097485da25f5","CI合成640x480x12")}
LOCAL={"base":("d018a9355fac86e407e031102da50768","镇安保留1"),
       "synth":("c0c79f1ab3365499f5f26b950df75b0d","镇安保留9/M7回收")}
def md5(p):
 h=hashlib.md5()
 with open(p,'rb') as f:
  for c in iter(lambda:f.read(1<<20),b''): h.update(c)
 return h.hexdigest()
root=sys.argv[1] if len(sys.argv)>1 else "runs"; bad=0
for name,(want,desc) in CI.items():
 p=f"{root}/{name}/out.argb"; got=md5(p) if os.path.exists(p) else "MISSING"
 ok=got==want; print(f"{'OK ' if ok else 'RED'} ci-{name} md5={got} want={want} ({desc})"); bad+=0 if ok else 1
if os.path.exists(f"{root}/base/out.argb"):
 for name,(want,desc) in LOCAL.items():
  p=f"{root}/{name}/out.argb"; got=md5(p) if os.path.exists(p) else "MISSING"
  ok=got==want; print(f"{'OK ' if ok else 'RED'} local-{name} md5={got} want={want} ({desc})"); bad+=0 if ok else 1
sys.exit(1 if bad else 0)
