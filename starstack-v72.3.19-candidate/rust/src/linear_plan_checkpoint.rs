//! LPlan / Transform 持久化快照。
//!
//! 该模块保存已完成配准阶段所需的不可变计划数据，供后续把检查点接入
//! Pass A / Pass B 执行循环。当前版本不宣称已实现累积器中途续算。
use crate::aligner::{LensWarp, CorrGrid, FineField, Transform};
use crate::detector::Star;
use crate::linear::LPlan;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"SFLP0002";
const MAX_PLANS: usize = 100_000;
const MAX_FINGERPRINT: usize = 4096;
const MAX_STARS_PER_PLAN: usize = 100_000;
const MAX_TOTAL_STARS: usize = 2_000_000;
const MAX_CHROMA_SAMPLES: usize = 2_000_000;
const MAX_FINE_CELLS: usize = 65_536;
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
static NONCE: AtomicU64 = AtomicU64::new(1);

pub fn save_atomic(path: &Path, fingerprint: &str, plans: &[LPlan]) -> Result<(), String> {
    let bytes = encode(fingerprint, plans)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".linear-plans-{}-{}.part", std::process::id(), nonce));
    let result = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        if let Ok(dir) = File::open(parent) { let _ = dir.sync_all(); }
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result
}

pub fn load(path: &Path, expected_fingerprint: &str) -> Result<Vec<LPlan>, String> {
    if expected_fingerprint.is_empty() || expected_fingerprint.len() > MAX_FINGERPRINT { return Err("配准计划期望指纹无效".into()); }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len < 16 || len > MAX_FILE_BYTES { return Err("配准计划检查点文件长度无效".into()); }
    let mut bytes = Vec::with_capacity(len as usize);
    f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    decode(&bytes, expected_fingerprint)
}

fn encode(fingerprint: &str, plans: &[LPlan]) -> Result<Vec<u8>, String> {
    if fingerprint.is_empty() || fingerprint.len() > MAX_FINGERPRINT || fingerprint.as_bytes().contains(&0) { return Err("配准计划输入指纹无效".into()); }
    if plans.is_empty() || plans.len() > MAX_PLANS { return Err("配准计划数量无效".into()); }
    let mut total_stars = 0usize;
    let mut seen_indices = HashSet::with_capacity(plans.len());
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    put_string(&mut out, fingerprint)?;
    put_u32(&mut out, plans.len())?;
    for p in plans {
        if p.index < 0 || !seen_indices.insert(p.index) || !p.qw.is_finite() || p.qw < 0.0 || !p.gain.is_finite()
            || p.off.iter().any(|v| !v.is_finite()) {
            return Err("配准计划参数包含非法值".into());
        }
        if p.gate_stars.len() > MAX_STARS_PER_PLAN { return Err("配准星点数量超限".into()); }
        total_stars = total_stars.checked_add(p.gate_stars.len()).ok_or("配准星点数量溢出")?;
        if total_stars > MAX_TOTAL_STARS { return Err("配准星点总量超限".into()); }
        put_i32(&mut out, p.index);
        put_f32(&mut out, p.qw);
        put_f32(&mut out, p.gain);
        for v in p.off { put_f32(&mut out, v); }
        put_u32(&mut out, p.gate_stars.len())?;
        for s in &p.gate_stars {
            if !s.x.is_finite() || !s.y.is_finite() || !s.value.is_finite() || !s.peak.is_finite() {
                return Err("配准星点包含非有限值".into());
            }
            put_f32(&mut out, s.x); put_f32(&mut out, s.y);
            put_f32(&mut out, s.value); put_f32(&mut out, s.peak); put_i32(&mut out, s.area);
        }
        match &p.chroma_corr {
            None => out.push(0),
            Some(c) => {
                if c[0].len() != c[1].len() || c[0].len() > MAX_CHROMA_SAMPLES
                    || c.iter().flatten().any(|v| !v.is_finite()) {
                    return Err("配准色度校正格无效".into());
                }
                out.push(1); put_u32(&mut out, c[0].len())?;
                for v in &c[0] { put_f32(&mut out, *v); }
                for v in &c[1] { put_f32(&mut out, *v); }
            }
        }
        match &p.tf { None => out.push(0), Some(t) => { out.push(1); put_transform(&mut out, t)?; } }
        if out.len() as u64 > MAX_FILE_BYTES { return Err("配准计划检查点超过文件大小上限".into()); }
    }
    let crc = crc32(&out); put_u32_raw(&mut out, crc);
    Ok(out)
}

fn decode(bytes: &[u8], expected_fingerprint: &str) -> Result<Vec<LPlan>, String> {
    if bytes.len() < 16 || bytes.len() as u64 > MAX_FILE_BYTES { return Err("配准计划检查点长度无效".into()); }
    let n = bytes.len() - 4;
    let expected = u32::from_le_bytes(bytes[n..].try_into().unwrap());
    if crc32(&bytes[..n]) != expected { return Err("配准计划检查点 CRC32 校验失败".into()); }
    let mut r = Reader { b: &bytes[..n], at: 0 };
    if r.take(8)? != MAGIC { return Err("配准计划检查点版本不受支持".into()); }
    let fingerprint = r.string(MAX_FINGERPRINT)?;
    if fingerprint != expected_fingerprint { return Err("配准计划输入指纹不匹配".into()); }
    let count = r.count(MAX_PLANS)?;
    if count == 0 { return Err("配准计划检查点为空".into()); }
    let mut out = Vec::with_capacity(count);
    let mut seen_indices = HashSet::with_capacity(count);
    let mut total_stars = 0usize;
    for _ in 0..count {
        let index = r.i32()?; let qw = r.f32()?; let gain = r.f32()?;
        let off = [r.f32()?, r.f32()?, r.f32()?];
        if index < 0 || !seen_indices.insert(index) || !qw.is_finite() || qw < 0.0 || !gain.is_finite() || off.iter().any(|v| !v.is_finite()) {
            return Err("配准计划参数无效".into());
        }
        let ns = r.count(MAX_STARS_PER_PLAN)?;
        total_stars = total_stars.checked_add(ns).ok_or("配准星点数量溢出")?;
        if total_stars > MAX_TOTAL_STARS { return Err("配准星点总量超限".into()); }
        let mut gate_stars = Vec::with_capacity(ns);
        for _ in 0..ns {
            let s = Star { x: r.f32()?, y: r.f32()?, value: r.f32()?, peak: r.f32()?, area: r.i32()? };
            if !s.x.is_finite() || !s.y.is_finite() || !s.value.is_finite() || !s.peak.is_finite() {
                return Err("配准星点包含非有限值".into());
            }
            gate_stars.push(s);
        }
        let chroma_corr = match r.u8()? {
            0 => None,
            1 => { let len = r.count(MAX_CHROMA_SAMPLES)?; let mut a=Vec::with_capacity(len); let mut b=Vec::with_capacity(len);
                for _ in 0..len { a.push(r.f32_finite()?); } for _ in 0..len { b.push(r.f32_finite()?); } Some([a,b]) },
            _ => return Err("配准色度校正标志非法".into()),
        };
        let tf = match r.u8()? { 0 => None, 1 => Some(read_transform(&mut r)?), _ => return Err("配准变换标志非法".into()) };
        out.push(LPlan { index, tf, gate_stars, chroma_corr, qw, gain, off });
    }
    if r.at != r.b.len() { return Err("配准计划检查点包含尾随数据".into()); }
    Ok(out)
}

fn put_transform(o: &mut Vec<u8>, t: &Transform) -> Result<(), String> {
    if t.affine.iter().flatten().any(|v| !v.is_finite()) || !t.ncx.is_finite() || !t.ncy.is_finite()
        || !t.ns.is_finite() || t.ns.abs() < 1e-12
        || [t.median_residual, t.val_median, t.val_frac2].iter().any(|v| v.is_infinite())
        || t.dbg.iter().chain(t.edge_dbg.iter()).any(|v| v.is_infinite())
        || t.coef_x.len() != t.coef_y.len()
        || t.coef_x.len() > 10 || (t.poly && t.coef_x.len() != 6 && t.coef_x.len() != 10)
        || (!t.poly && !t.coef_x.is_empty())
        || t.coef_x.iter().chain(t.coef_y.iter()).any(|v| !v.is_finite()) {
        return Err("配准变换参数无效".into());
    }
    for row in t.affine { for v in row { put_f64(o, v); } }
    o.push(t.poly as u8); o.push(t.cubic as u8);
    put_u32(o, t.coef_x.len())?;
    for v in &t.coef_x { put_f64(o, *v); } for v in &t.coef_y { put_f64(o, *v); }
    for v in [t.ncx,t.ncy,t.ns,t.median_residual,t.val_median,t.val_frac2] { put_f64(o,v); }
    put_i32(o,t.pair_count); put_i32(o,t.val_n); put_i32(o,t.corr_w); put_i32(o,t.corr_h);
    for v in t.dbg { put_f32(o,v); } for v in t.edge_dbg { put_f32(o,v); }
    match &t.corr { None=>o.push(0), Some(c)=>{ if c.vx.iter().chain(c.vy.iter()).any(|v| !v.is_finite()) { return Err("配准残差场包含非有限值".into()); } o.push(1); for v in c.vx { put_f64(o,v); } for v in c.vy { put_f64(o,v); } } }
    match &t.fine { None=>o.push(0), Some(f)=>{
        let cells=f.nx.checked_mul(f.ny).ok_or("细配准场尺寸溢出")?;
        if f.nx<2 || f.ny<2 || f.nx>256 || f.ny>256 || cells>MAX_FINE_CELLS || f.vx.len()!=cells || f.vy.len()!=cells
            || f.vx.iter().chain(f.vy.iter()).any(|v| !v.is_finite()) { return Err("细配准场无效".into()); }
        o.push(1); put_u32(o,f.nx)?; put_u32(o,f.ny)?; for v in &f.vx {put_f64(o,*v);} for v in &f.vy {put_f64(o,*v);}
    } }
    match &t.lens { None=>o.push(0), Some(l)=>{
        let v: Vec<f64> = [l.cx,l.cy,l.r].into_iter().chain(l.k).chain(l.h).chain(l.ki).collect();
        if v.iter().any(|x| !x.is_finite()) || l.r.abs() < 1e-12 { return Err("配准镜头模型无效".into()); }
        o.push(1); for x in v { put_f64(o,x); }
    } }
    Ok(())
}
fn read_transform(r: &mut Reader<'_>) -> Result<Transform,String> {
    let mut affine=[[0.0;3];2]; for row in &mut affine { for v in row { *v=r.f64_finite()?; } }
    let poly=r.bool()?; let cubic=r.bool()?; let n=r.count(10)?;
    if poly && n!=6 && n!=10 || !poly && n!=0 { return Err("配准多项式系数数量非法".into()); }
    let mut coef_x=Vec::with_capacity(n); let mut coef_y=Vec::with_capacity(n);
    for _ in 0..n {coef_x.push(r.f64_finite()?);} for _ in 0..n {coef_y.push(r.f64_finite()?);}
    let ncx=r.f64_finite()?; let ncy=r.f64_finite()?; let ns=r.f64_finite()?;
    if ns.abs()<1e-12 {return Err("配准归一化尺度无效".into());}
    let median_residual=r.f64_diag()?; let val_median=r.f64_diag()?; let val_frac2=r.f64_diag()?;
    let pair_count=r.i32()?; let val_n=r.i32()?; let corr_w=r.i32()?; let corr_h=r.i32()?;
    let mut dbg=[0.0;6]; for v in &mut dbg {*v=r.f32_diag()?;} let mut edge_dbg=[0.0;6]; for v in &mut edge_dbg {*v=r.f32_diag()?;}
    let corr=match r.u8()? {0=>None,1=>{let mut vx=[0.0;16];let mut vy=[0.0;16];for v in &mut vx {*v=r.f64_finite()?;}for v in &mut vy {*v=r.f64_finite()?;}Some(CorrGrid{vx,vy})},_=>return Err("配准残差场标志非法".into())};
    let fine=match r.u8()? {0=>None,1=>{let nx=r.count(256)?;let ny=r.count(256)?;let cells=nx.checked_mul(ny).ok_or("细配准场尺寸溢出")?;if nx<2||ny<2||cells>MAX_FINE_CELLS{return Err("细配准场尺寸无效".into());}let mut vx=Vec::with_capacity(cells);let mut vy=Vec::with_capacity(cells);for _ in 0..cells{vx.push(r.f64_finite()?);}for _ in 0..cells{vy.push(r.f64_finite()?);}Some(FineField{nx,ny,vx,vy})},_=>return Err("细配准场标志非法".into())};
    let lens=match r.u8()? {0=>None,1=>{let mut v=[0.0;18];for x in &mut v{*x=r.f64_finite()?;}if v[2].abs()<1e-12{return Err("配准镜头尺度无效".into());}
        Some(LensWarp{cx:v[0],cy:v[1],r:v[2],k:[v[3],v[4],v[5]],h:v[6..14].try_into().unwrap(),ki:v[14..18].try_into().unwrap()})},_=>return Err("配准镜头模型标志非法".into())};
    Ok(Transform{affine,poly,cubic,lens,coef_x,coef_y,ncx,ncy,ns,pair_count,median_residual,val_median,val_frac2,val_n,corr,fine,corr_w,corr_h,dbg,edge_dbg,pre_shift:[0.0,0.0]})
}
fn put_string(o:&mut Vec<u8>,v:&str)->Result<(),String>{if v.len()>MAX_FINGERPRINT{return Err("配准计划指纹过长".into());}put_u32(o,v.len())?;o.extend_from_slice(v.as_bytes());Ok(())}
fn put_u32(o:&mut Vec<u8>,v:usize)->Result<(),String>{let n=u32::try_from(v).map_err(|_|"检查点数量超出 u32")?;put_u32_raw(o,n);Ok(())}
fn put_u32_raw(o:&mut Vec<u8>,v:u32){o.extend_from_slice(&v.to_le_bytes());}
fn put_i32(o:&mut Vec<u8>,v:i32){o.extend_from_slice(&v.to_le_bytes());}
fn put_f32(o:&mut Vec<u8>,v:f32){o.extend_from_slice(&v.to_bits().to_le_bytes());}
fn put_f64(o:&mut Vec<u8>,v:f64){o.extend_from_slice(&v.to_bits().to_le_bytes());}
fn crc32(b:&[u8])->u32{let mut c=!0u32;for &x in b{c^=x as u32;for _ in 0..8{c=(c>>1)^(0xedb88320&(0u32.wrapping_sub(c&1)));}}!c}
struct Reader<'a>{b:&'a[u8],at:usize}
impl<'a> Reader<'a>{fn take(&mut self,n:usize)->Result<&'a[u8],String>{let e=self.at.checked_add(n).ok_or("配准检查点偏移溢出")?;if e>self.b.len(){return Err("配准检查点数据截断".into());}let s=&self.b[self.at..e];self.at=e;Ok(s)}fn u8(&mut self)->Result<u8,String>{Ok(self.take(1)?[0])}fn bool(&mut self)->Result<bool,String>{match self.u8()?{0=>Ok(false),1=>Ok(true),_=>Err("布尔标志非法".into())}}fn count(&mut self,max:usize)->Result<usize,String>{let n=u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize;if n>max{Err("配准检查点数组数量超限".into())}else{Ok(n)}}fn i32(&mut self)->Result<i32,String>{Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))}fn string(&mut self,max:usize)->Result<String,String>{let n=self.count(max)?;if n==0{return Err("配准计划指纹为空".into());}String::from_utf8(self.take(n)?.to_vec()).map_err(|_|"配准计划指纹不是 UTF-8".into())}fn f32(&mut self)->Result<f32,String>{Ok(f32::from_bits(u32::from_le_bytes(self.take(4)?.try_into().unwrap())))}fn f32_finite(&mut self)->Result<f32,String>{let v=self.f32()?;if v.is_finite(){Ok(v)}else{Err("配准检查点包含非有限 f32".into())}}fn f32_diag(&mut self)->Result<f32,String>{let v=self.f32()?;if v.is_infinite(){Err("配准诊断包含无穷值".into())}else{Ok(v)}}fn f64(&mut self)->Result<f64,String>{Ok(f64::from_bits(u64::from_le_bytes(self.take(8)?.try_into().unwrap())))}fn f64_finite(&mut self)->Result<f64,String>{let v=self.f64()?;if v.is_finite(){Ok(v)}else{Err("配准检查点包含非有限 f64".into())}}fn f64_diag(&mut self)->Result<f64,String>{let v=self.f64()?;if v.is_infinite(){Err("配准诊断包含无穷值".into())}else{Ok(v)}}}

#[cfg(test)]
mod tests{
 use super::*; use std::time::{SystemTime,UNIX_EPOCH};
 fn sample()->Vec<LPlan>{let mut t=Transform::from_affine([[1.0,0.0,2.0],[0.0,1.0,3.0]]);t.corr=Some(CorrGrid{vx:[0.25;16],vy:[-0.5;16]});t.fine=Some(FineField{nx:2,ny:2,vx:vec![0.0,0.1,0.2,0.3],vy:vec![0.0,-0.1,-0.2,-0.3]});t.lens=Some(LensWarp{cx:1.0,cy:2.0,r:3.0,k:[-0.05,0.04,-0.01],h:[1.0,0.0,0.1,0.0,1.0,0.2,0.0,0.0],ki:[0.05,-0.03,0.01,0.0]});vec![LPlan{index:0,tf:Some(t),gate_stars:vec![Star{x:1.0,y:2.0,value:3.0,peak:4.0,area:5}],chroma_corr:Some([vec![0.1,0.2],vec![-0.1,-0.2]]),qw:0.9,gain:1.1,off:[0.01,0.02,0.03]}]}
 #[test]fn plan_round_trip_preserves_transform_and_calibration(){let p=sample();let b=encode("source-options-fingerprint", &p).unwrap();let q=decode(&b, "source-options-fingerprint").unwrap();assert_eq!(q.len(),1);assert_eq!(q[0].index,0);assert_eq!(q[0].gate_stars.len(),1);assert_eq!(q[0].chroma_corr.as_ref().unwrap()[0],vec![0.1,0.2]);let t=q[0].tf.as_ref().unwrap();assert_eq!(t.corr.as_ref().unwrap().vx[0],0.25);assert_eq!(t.fine.as_ref().unwrap().ny,2);assert_eq!(t.affine[0][2],2.0);assert_eq!(t.lens.unwrap().h[5],0.2);assert_eq!(t.lens.unwrap().ki[1],-0.03);assert!(decode(&b,"different-source").is_err());}
 #[test]fn plan_checkpoint_rejects_corruption(){let mut b=encode("source-options-fingerprint", &sample()).unwrap();let i=b.len()/2;b[i]^=0x40;assert!(decode(&b, "source-options-fingerprint").is_err());}
 #[test]fn plan_checkpoint_rejects_nonfinite_weights(){let mut p=sample();p[0].qw=f32::NAN;assert!(encode("source-options-fingerprint", &p).is_err());}
 #[test]fn plan_checkpoint_rejects_duplicate_frame_indices(){let mut p=sample();let q=p[0].clone();p.push(q);assert!(encode("source-options-fingerprint", &p).is_err());}
 #[test]fn plan_checkpoint_atomic_file_round_trip(){let n=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();let d=std::env::temp_dir().join(format!("sf-plan-checkpoint-{}-{}",std::process::id(),n));fs::create_dir_all(&d).unwrap();let f=d.join("plans.bin");save_atomic(&f,"source-options-fingerprint",&sample()).unwrap();let q=load(&f,"source-options-fingerprint").unwrap();assert_eq!(q[0].index,0);let _=fs::remove_dir_all(d);}
}
