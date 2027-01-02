//! Minimal FITS primary-image decoder for the native linear pipeline.
//! Supports BITPIX 8/16/32/64/-32/-64, 2-D mono and planar 3-D RGB.
//! Pixel values are kept linear and scaled with BSCALE/BZERO. BLANK pixels
//! are represented as NaN; callers must preserve or explicitly mask them.
use std::fs;
use std::path::Path;

const BLOCK: usize = 2880;
const CARD: usize = 80;
const MAX_PIXELS: u64 = 1_000_000_000;

#[derive(Clone, Debug)]
pub struct FitsImage {
    pub width: usize,
    pub height: usize,
    /// Interleaved RGB float32 in stored/display orientation.
    pub rgb: Vec<[f32; 3]>,
    pub bitpix: i32,
    pub bscale: f64,
    pub bzero: f64,
    pub row_order: String,
    pub invalid_pixels: usize,
    /// Bayer CFA 通道映射 (存储坐标); Some 时 rgb 仍为灰度复制,
    /// 调用方必须去马赛克或明确拒绝, 不得当灰度图使用。
    pub bayer: Option<[[i32; 2]; 2]>,
}

fn parse_value(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() { return Ok(String::new()); }
    if let Some(rest) = s.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') { chars.next(); out.push('\''); }
                else { break; }
            } else { out.push(ch); }
        }
        return Ok(out.trim().to_string());
    }
    Ok(s.split('/').next().unwrap_or("").trim().replace('D', "E").replace('d', "e"))
}

fn read_header(data: &[u8]) -> Result<(std::collections::HashMap<String, String>, usize), String> {
    let mut map = std::collections::HashMap::new();
    let mut offset = 0usize;
    loop {
        let end = offset.checked_add(BLOCK).ok_or("FITS header offset overflow")?;
        if end > data.len() { return Err("FITS header truncated before END".into()); }
        for card in data[offset..end].chunks_exact(CARD) {
            let key = std::str::from_utf8(&card[..8]).map_err(|_| "FITS header key is not ASCII")?.trim();
            if key == "END" { return Ok((map, end)); }
            if !key.is_empty() && &card[8..10] == b"= " {
                let raw = std::str::from_utf8(&card[10..]).map_err(|_| "FITS header value is not ASCII")?;
                map.insert(key.to_string(), parse_value(raw)?);
            }
        }
        offset = end;
    }
}

fn int(map: &std::collections::HashMap<String, String>, key: &str) -> Result<i64, String> {
    map.get(key).ok_or_else(|| format!("FITS 缺少 {}", key))?.parse().map_err(|_| format!("FITS {} 无效", key))
}
fn float(map: &std::collections::HashMap<String, String>, key: &str, default: f64) -> Result<f64, String> {
    let v = match map.get(key) { Some(s) => s.parse::<f64>().map_err(|_| format!("FITS {} 无效", key))?, None => default };
    if !v.is_finite() { return Err(format!("FITS {} 非有限值", key)); }
    Ok(v)
}

/// Parse BLANK strictly. Silently ignoring a malformed BLANK card would turn
/// explicitly undefined integer samples into apparently valid image data.
fn blank_value(map: &std::collections::HashMap<String, String>, bitpix: i32) -> Result<Option<i64>, String> {
    if bitpix <= 0 { return Ok(None); }
    let Some(raw) = map.get("BLANK") else { return Ok(None); };
    let value = raw.parse::<i64>().map_err(|_| "FITS BLANK 无效".to_string())?;
    let in_range = match bitpix {
        8 => (0..=u8::MAX as i64).contains(&value),
        16 => (i16::MIN as i64..=i16::MAX as i64).contains(&value),
        32 => (i32::MIN as i64..=i32::MAX as i64).contains(&value),
        64 => true,
        _ => false,
    };
    if !in_range { return Err(format!("FITS BLANK 超出 BITPIX={} 的整数范围", bitpix)); }
    Ok(Some(value))
}


/// Bayer CFA 识别: BAYERPAT (RGGB/BGGR/GRBG/GBRG) + XBAYROFF/YBAYROFF。
/// 返回存储坐标系 [2][2] 通道映射 (0=R 1=G 2=B); 无 BAYERPAT 返回 None;
/// 有但无法识别明确报错, 不静默当灰度。
fn bayer_pattern(map: &std::collections::HashMap<String, String>) -> Result<Option<([[i32; 2]; 2], String)>, String> {
    let Some(raw) = map.get("BAYERPAT") else { return Ok(None) };
    let pat = raw.trim().to_ascii_uppercase();
    let ch = |c: u8| -> Option<i32> { match c { b'R' => Some(0), b'G' => Some(1), b'B' => Some(2), _ => None } };
    let b = pat.as_bytes();
    if b.len() != 4 { return Err(format!("不支持 FITS BAYERPAT={}（仅 RGGB/BGGR/GRBG/GBRG）", pat)); }
    let mut cfa = [[0i32; 2]; 2];
    for i in 0..4 {
        cfa[i / 2][i % 2] = ch(b[i]).ok_or_else(|| format!("不支持 FITS BAYERPAT={}", pat))?;
    }
    // 合法 Bayer: 两绿对角 + 一红一蓝
    let greens = cfa.iter().flatten().filter(|c| **c == 1).count();
    let green_diag = (cfa[0][0] == 1 && cfa[1][1] == 1) || (cfa[0][1] == 1 && cfa[1][0] == 1);
    if greens != 2 || !green_diag {
        return Err(format!("FITS BAYERPAT={} 不是合法 Bayer 排列", pat));
    }
    let xoff = match map.get("XBAYROFF") { Some(v) => v.parse::<i64>().map_err(|_| "FITS XBAYROFF 无效")?, None => 0 };
    let yoff = match map.get("YBAYROFF") { Some(v) => v.parse::<i64>().map_err(|_| "FITS YBAYROFF 无效")?, None => 0 };
    let mut shifted = [[0i32; 2]; 2];
    for y in 0..2 { for x in 0..2 {
        shifted[y][x] = cfa[((y as i64 + yoff).rem_euclid(2)) as usize][((x as i64 + xoff).rem_euclid(2)) as usize];
    } }
    Ok(Some((shifted, pat)))
}

fn reject_compressed(map: &std::collections::HashMap<String, String>) -> Result<(), String> {
    if map.contains_key("ZIMAGE") || map.contains_key("ZCMPTYPE") {
        return Err("不支持压缩 FITS（ZIMAGE/RICE/GZIP），请先解压为普通 FITS".into());
    }
    if int(map, "NAXIS")? == 0 {
        return Err("FITS 主 HDU 无图像数据（NAXIS=0，疑似压缩 FITS 扩展或多扩展文件），不支持；请先解压/导出主 HDU 图像".into());
    }
    Ok(())
}

fn checked_bitpix(map: &std::collections::HashMap<String, String>) -> Result<i32, String> {
    i32::try_from(int(map, "BITPIX")?).map_err(|_| "FITS BITPIX 超出整数范围".to_string())
}

pub fn decode_primary(data: &[u8]) -> Result<FitsImage, String> {
    let (h, offset) = read_header(data)?;
    if h.get("SIMPLE").map(String::as_str) != Some("T") { return Err("不是标准 SIMPLE FITS 主 HDU".into()); }
    reject_compressed(&h)?;
    let bayer = bayer_pattern(&h)?.map(|(cfa, _)| cfa);
    let bitpix = checked_bitpix(&h)?;
    let bytes_per = match bitpix { 8 => 1usize, 16 => 2, 32 | -32 => 4, 64 | -64 => 8, _ => return Err(format!("不支持 FITS BITPIX={}", bitpix)) };
    let naxis = int(&h, "NAXIS")?;
    if naxis != 2 && naxis != 3 { return Err(format!("仅支持 NAXIS=2/3，当前 {}", naxis)); }
    let width = usize::try_from(int(&h, "NAXIS1")?).map_err(|_| "FITS 宽度无效")?;
    let height = usize::try_from(int(&h, "NAXIS2")?).map_err(|_| "FITS 高度无效")?;
    if width == 0 || height == 0 { return Err("FITS 图像尺寸必须大于零".into()); }
    let planes = if naxis == 3 { if int(&h, "NAXIS3")? != 3 { return Err("仅支持 NAXIS3=3 的 RGB 平面".into()); } 3usize } else { 1usize };
    let count = (width as u64).checked_mul(height as u64).and_then(|v| v.checked_mul(planes as u64)).ok_or("FITS 像素数溢出")?;
    if count > MAX_PIXELS { return Err("FITS 图像总像素数（含颜色平面）超过安全上限".into()); }
    let need = usize::try_from(count).ok().and_then(|n| n.checked_mul(bytes_per)).ok_or("FITS 数据长度溢出")?;
    if data.len().saturating_sub(offset) < need { return Err(format!("FITS 图像数据截断：需要 {} 字节", need)); }
    let bscale = float(&h, "BSCALE", 1.0)?;
    let bzero = float(&h, "BZERO", 0.0)?;
    let blank = blank_value(&h, bitpix)?;
    let plane_len = width * height;
    let mut values = Vec::with_capacity(count as usize);
    let mut invalid = 0usize;
    for i in 0..count as usize {
        let p = &data[offset + i * bytes_per..offset + (i + 1) * bytes_per];
        let (v, raw_int) = match bitpix {
            8 => (p[0] as f64, Some(p[0] as i64)),
            16 => (i16::from_be_bytes([p[0],p[1]]) as f64, Some(i16::from_be_bytes([p[0],p[1]]) as i64)),
            32 => (i32::from_be_bytes(p.try_into().unwrap()) as f64, Some(i32::from_be_bytes(p.try_into().unwrap()) as i64)),
            64 => (i64::from_be_bytes(p.try_into().unwrap()) as f64, Some(i64::from_be_bytes(p.try_into().unwrap()))),
            -32 => (f32::from_be_bytes(p.try_into().unwrap()) as f64, None),
            -64 => (f64::from_be_bytes(p.try_into().unwrap()), None),
            _ => unreachable!(),
        };
        if blank.is_some() && raw_int == blank { values.push(f32::NAN); continue; }
        let scaled = v * bscale + bzero;
        // Floating FITS may legitimately contain NaN/Inf samples. Keep the
        // frame usable and represent those samples as invalid, matching the
        // streaming reader's validity-mask semantics.
        if !scaled.is_finite() || scaled.abs() > f32::MAX as f64 {
            values.push(f32::NAN);
        } else {
            values.push(scaled as f32);
        }
    }
    let mut rgb = vec![[0.0f32; 3]; plane_len];
    if planes == 1 {
        for i in 0..plane_len { rgb[i] = [values[i]; 3]; }
    } else {
        for i in 0..plane_len { rgb[i] = [values[i], values[plane_len+i], values[2*plane_len+i]]; }
    }
    // A pixel is valid only when every channel is finite. Normalize all
    // channels to NaN so full-frame and streaming paths agree exactly.
    for pixel in &mut rgb {
        if !pixel.iter().all(|v| v.is_finite()) {
            *pixel = [f32::NAN; 3];
            invalid += 1;
        }
    }
    let row_order = h.get("ROWORDER").cloned().unwrap_or_else(|| "BOTTOM-UP".into()).trim().to_ascii_uppercase();
    match row_order.as_str() {
        "TOP-DOWN" => {},
        "BOTTOM-UP" => for y in 0..height/2 { for x in 0..width { rgb.swap(y*width+x, (height-1-y)*width+x); } },
        _ => return Err(format!("不支持 FITS ROWORDER={}", row_order)),
    }
    Ok(FitsImage { width, height, rgb, bitpix, bscale, bzero, row_order, invalid_pixels: invalid, bayer })
}

pub fn read_primary(path: &Path) -> Result<FitsImage, String> {
    let bytes = fs::read(path).map_err(|e| format!("读取 FITS 文件失败（{}）：{}", path.display(), e))?;
    decode_primary(&bytes).map_err(|e| format!("FITS {}：{}", path.display(), e))
}

/// Seek-based FITS primary-image reader. Unlike `read_primary`, this keeps only
/// one requested band in memory and is suitable for large astronomical frames.
pub struct FitsStream {
    file: std::fs::File,
    pub width: usize,
    pub height: usize,
    pub bitpix: i32,
    pub planes: usize,
    pub bscale: f64,
    pub bzero: f64,
    pub row_order: String,
    /// Bayer CFA 通道映射 (存储坐标) 与原始 BAYERPAT 名; 仅单平面时 Some。
    pub bayer: Option<[[i32; 2]; 2]>,
    pub bayer_name: String,
    data_offset: u64,
    bytes_per: usize,
    blank: Option<i64>,
}

impl FitsStream {
    pub fn open(path: &Path) -> Result<Self, String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(path)
            .map_err(|e| format!("打开 FITS 文件失败（{}）：{}", path.display(), e))?;
        let mut map = std::collections::HashMap::new();
        let mut block = [0u8; BLOCK];
        let mut offset = 0u64;
        let mut ended = false;
        while !ended {
            file.read_exact(&mut block).map_err(|e| format!("FITS 头部不完整：{}", e))?;
            for card in block.chunks_exact(CARD) {
                let key = std::str::from_utf8(&card[..8]).map_err(|_| "FITS 头部键非 ASCII")?.trim();
                if key == "END" { ended = true; break; }
                if !key.is_empty() && &card[8..10] == b"= " {
                    let raw = std::str::from_utf8(&card[10..]).map_err(|_| "FITS 头部值非 ASCII")?;
                    map.insert(key.to_string(), parse_value(raw)?);
                }
            }
            offset = offset.checked_add(BLOCK as u64).ok_or("FITS 头部偏移溢出")?;
        }
        if map.get("SIMPLE").map(String::as_str) != Some("T") { return Err("不是标准 SIMPLE FITS 主 HDU".into()); }
        reject_compressed(&map)?;
        let (bayer, bayer_name) = match bayer_pattern(&map)? {
            Some((cfa, name)) => (Some(cfa), name),
            None => (None, String::new()),
        };
        let bitpix = checked_bitpix(&map)?;
        let bytes_per = match bitpix { 8 => 1, 16 => 2, 32 | -32 => 4, 64 | -64 => 8, _ => return Err(format!("不支持 FITS BITPIX={}", bitpix)) };
        let naxis = int(&map, "NAXIS")?;
        if naxis != 2 && naxis != 3 { return Err("仅支持 FITS NAXIS=2/3".into()); }
        let width = usize::try_from(int(&map, "NAXIS1")?).map_err(|_| "FITS 宽度无效")?;
        let height = usize::try_from(int(&map, "NAXIS2")?).map_err(|_| "FITS 高度无效")?;
        if width == 0 || height == 0 || (width as u64).checked_mul(height as u64).filter(|n| *n <= MAX_PIXELS).is_none() { return Err("FITS 图像尺寸无效或超过安全上限".into()); }
        let planes = if naxis == 3 { if int(&map, "NAXIS3")? != 3 { return Err("仅支持 NAXIS3=3 的 RGB 平面".into()); } 3 } else { 1 };
        if bayer.is_some() && planes != 1 {
            return Err("FITS 同时声明 BAYERPAT 与三平面 RGB，元数据矛盾".into());
        }
        let total_pixels = (width as u64).checked_mul(height as u64).and_then(|n| n.checked_mul(planes as u64)).ok_or("FITS 总像素数溢出")?;
        if total_pixels > MAX_PIXELS { return Err("FITS 图像总像素数（含颜色平面）超过安全上限".into()); }
        let bscale = float(&map, "BSCALE", 1.0)?;
        let bzero = float(&map, "BZERO", 0.0)?;
        let blank = blank_value(&map, bitpix)?;
        let row_order = map.get("ROWORDER").cloned().unwrap_or_else(|| "BOTTOM-UP".into()).trim().to_ascii_uppercase();
        if row_order != "TOP-DOWN" && row_order != "BOTTOM-UP" { return Err(format!("不支持 FITS ROWORDER={}", row_order)); }
        let data_bytes = (width as u64).checked_mul(height as u64).and_then(|n| n.checked_mul(planes as u64)).and_then(|n| n.checked_mul(bytes_per as u64)).ok_or("FITS 数据长度溢出")?;
        let file_len = file.metadata().map_err(|e| e.to_string())?.len();
        if file_len < offset.checked_add(data_bytes).ok_or("FITS 文件长度溢出")? { return Err("FITS 图像数据截断".into()); }
        file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        Ok(Self { file, width, height, bitpix, planes, bscale, bzero, row_order, bayer, bayer_name, data_offset: offset, bytes_per, blank })
    }

    pub fn describe(&self) -> String {
        let kind = if self.bayer.is_some() {
            format!("Bayer {}", self.bayer_name)
        } else if self.planes == 3 {
            "RGB三平面".to_string()
        } else {
            "灰度".to_string()
        };
        let mut s = format!("FITS{} {}", self.bitpix, kind);
        if self.bzero != 0.0 || self.bscale != 1.0 {
            s.push_str(&format!(" BZERO={} BSCALE={}", self.bzero, self.bscale));
        }
        s
    }

    /// Multiplier that maps this file's physical values into the engine's
    /// linear domain (nominal white = 1.0, the same convention as the DNG
    /// source). Integer data use the container range (unsigned-by-BZERO
    /// aware); floating-point data are classified by a strided maximum:
    /// <= 2 is already normalised, <= 1.5 x 65535 is ADU-scaled, anything
    /// larger is divided by its own maximum.
    pub fn engine_scale(&mut self) -> Result<f32, String> {
        let near = |a: f64, b: f64| (a - b).abs() < 0.5;
        let s = match self.bitpix {
            8 => 1.0 / 255.0,
            16 => if near(self.bzero, 32768.0) && self.bscale == 1.0 { 1.0 / 65535.0 } else { 1.0 / 32767.0 },
            32 => if near(self.bzero, 2147483648.0) && self.bscale == 1.0 { 1.0 / 4294967295.0 } else { 1.0 / 2147483647.0 },
            64 => 1.0 / 9.223372036854775807e18,
            _ => {
                let w = self.width;
                let (mut r, mut g, mut b, mut m) = (vec![0f32; w], vec![0f32; w], vec![0f32; w], vec![0u8; w]);
                let step = (self.height / 64).max(1);
                let mut mx = 0f32;
                let mut y = 0;
                while y < self.height {
                    self.read_band_planes(y, y + 1, &mut r, &mut g, &mut b, &mut m)?;
                    for i in 0..w { if m[i] == 1 { mx = mx.max(r[i]).max(g[i]).max(b[i]); } }
                    y += step;
                }
                if !(mx > 0.0) { 1.0 } else if mx <= 2.0 { 1.0 } else if mx <= 98304.0 { 1.0 / 65535.0 } else { 1.0 / mx as f64 }
            }
        };
        Ok(s as f32)
    }

    /// Read rows [y0,y1) directly into planar RGB buffers. Mono images are
    /// replicated into all three planes. `valid` is 1 only when every channel
    /// is finite and defined. This is the allocation-light path used by the
    /// linear stacking engine.
    pub fn read_band_planes(
        &mut self,
        y0: usize,
        y1: usize,
        out_r: &mut [f32],
        out_g: &mut [f32],
        out_b: &mut [f32],
        valid: &mut [u8],
    ) -> Result<(), String> {
        use std::io::{Read, Seek, SeekFrom};
        if y0 >= y1 || y1 > self.height { return Err("FITS 分带范围无效".into()); }
        let count = self.width.checked_mul(y1-y0).ok_or("FITS 分带尺寸溢出")?;
        if out_r.len() < count || out_g.len() < count || out_b.len() < count || valid.len() < count {
            return Err("FITS 分带输出缓冲区不足".into());
        }
        let row_bytes = self.width.checked_mul(self.bytes_per).ok_or("FITS 行长度溢出")?;
        let mut raw = vec![0u8; row_bytes];
        for dy in y0..y1 {
            let sy = if self.row_order == "BOTTOM-UP" { self.height - 1 - dy } else { dy };
            let out_y = dy-y0;
            for plane in 0..self.planes {
                let elem = (plane as u64 * self.width as u64 * self.height as u64) + sy as u64 * self.width as u64;
                let pos = self.data_offset.checked_add(elem.checked_mul(self.bytes_per as u64).ok_or("FITS 偏移溢出")?).ok_or("FITS 偏移溢出")?;
                self.file.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
                self.file.read_exact(&mut raw).map_err(|e| format!("读取 FITS 分带失败：{}", e))?;
                for x in 0..self.width {
                    let p = &raw[x*self.bytes_per..(x+1)*self.bytes_per];
                    let (v, raw_i) = match self.bitpix {
                        8 => (p[0] as f64, Some(p[0] as i64)),
                        16 => { let n=i16::from_be_bytes([p[0],p[1]]); (n as f64,Some(n as i64)) },
                        32 => { let n=i32::from_be_bytes(p.try_into().unwrap()); (n as f64,Some(n as i64)) },
                        64 => { let n=i64::from_be_bytes(p.try_into().unwrap()); (n as f64,Some(n)) },
                        -32 => (f32::from_be_bytes(p.try_into().unwrap()) as f64,None),
                        -64 => (f64::from_be_bytes(p.try_into().unwrap()),None),
                        _ => unreachable!(),
                    };
                    let idx=out_y*self.width+x;
                    if plane==0 { valid[idx]=1; }
                    if self.blank.is_some() && raw_i == self.blank {
                        valid[idx]=0;
                        out_r[idx]=f32::NAN; out_g[idx]=f32::NAN; out_b[idx]=f32::NAN;
                        continue;
                    }
                    let scaled=v*self.bscale+self.bzero;
                    if !scaled.is_finite() || scaled.abs()>f32::MAX as f64 {
                        valid[idx]=0;
                        out_r[idx]=f32::NAN; out_g[idx]=f32::NAN; out_b[idx]=f32::NAN;
                        continue;
                    }
                    let value=scaled as f32;
                    match plane {
                        0 => { out_r[idx]=value; if self.planes==1 { out_g[idx]=value; out_b[idx]=value; } },
                        1 => out_g[idx]=value,
                        2 => out_b[idx]=value,
                        _ => unreachable!(),
                    }
                }
            }
            for x in 0..self.width {
                let idx=out_y*self.width+x;
                if valid[idx]==0 {
                    out_r[idx]=f32::NAN; out_g[idx]=f32::NAN; out_b[idx]=f32::NAN;
                }
            }
        }
        Ok(())
    }

    /// Compatibility reader for callers that need interleaved RGB. The
    /// production LinearSource adapter uses `read_band_planes` to avoid the
    /// temporary interleaved image allocation and channel-copy pass.
    pub fn read_band(&mut self, y0: usize, y1: usize, rgb: &mut [[f32; 3]], valid: &mut [u8]) -> Result<(), String> {
        if y0 >= y1 || y1 > self.height { return Err("FITS 分带范围无效".into()); }
        let count=self.width.checked_mul(y1-y0).ok_or("FITS 分带尺寸溢出")?;
        if rgb.len()<count || valid.len()<count { return Err("FITS 分带缓冲区不足".into()); }
        let mut r=vec![0.0f32;count];
        let mut g=vec![0.0f32;count];
        let mut b=vec![0.0f32;count];
        self.read_band_planes(y0,y1,&mut r,&mut g,&mut b,valid)?;
        for i in 0..count { rgb[i]=[r[i],g[i],b[i]]; }
        Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn card(k: &str, v: &str) -> [u8; 80] { let s = format!("{:<8}= {:<70}", k, v); let mut a=[b' ';80]; a.copy_from_slice(&s.as_bytes()[..80]); a }
    fn fixture(bitpix: i32, dims: &[usize], row: &str, extra: &[(&str, &str)], payload: &[u8]) -> Vec<u8> {
        let mut h=Vec::new(); h.extend(card("SIMPLE","T")); h.extend(card("BITPIX",&bitpix.to_string())); h.extend(card("NAXIS",&dims.len().to_string()));
        for (i,d) in dims.iter().enumerate() { h.extend(card(&format!("NAXIS{}",i+1),&d.to_string())); }
        if !row.is_empty() { h.extend(card("ROWORDER",&format!("'{}'",row))); }
        for (k,v) in extra { h.extend(card(k,v)); }
        let mut end=[b' ';80]; end[..8].copy_from_slice(b"END     "); h.extend(end);
        while h.len()%BLOCK!=0 { h.push(b' '); }
        h.extend(payload); h
    }
    #[test] fn reads_big_endian_i16_and_default_bottom_up() {
        let p=[0,1,0,2,0,3,0,4]; let b=fixture(16,&[2,2],"",&[],&p); let im=decode_primary(&b).unwrap();
        assert_eq!((im.width,im.height),(2,2)); assert_eq!(im.rgb[0][0],3.0); assert_eq!(im.rgb[3][2],2.0);
    }
    #[test] fn applies_bscale_bzero() {
        let b=fixture(16,&[1,1],"TOP-DOWN",&[("BSCALE","2"),("BZERO","10")],&[0,2]);
        assert_eq!(decode_primary(&b).unwrap().rgb[0],[14.0;3]);
    }
    #[test] fn reads_planar_rgb() {
        let p=[0,1,0,2,0,3]; let b=fixture(16,&[1,1,3],"TOP-DOWN",&[],&p); let im=decode_primary(&b).unwrap(); assert_eq!(im.rgb[0],[1.0,2.0,3.0]);
    }
    #[test] fn preserves_blank_as_nan() {
        let b=fixture(16,&[1,1],"TOP-DOWN",&[("BLANK","-32768")],&[0x80,0x00]);
        let im=decode_primary(&b).unwrap(); assert!(im.rgb[0][0].is_nan()); assert_eq!(im.invalid_pixels,1);
    }
    #[test] fn rejects_truncated_and_bad_dimensions() {
        let b=fixture(16,&[2,2],"TOP-DOWN",&[],&[0,1]); assert!(decode_primary(&b).is_err());
    }
    #[test] fn stream_reads_bands_without_full_frame_decode() {
        use std::io::Write;
        let payload=[0,1,0,2,0,3,0,4];
        let bytes=fixture(16,&[2,2],"TOP-DOWN",&[],&payload);
        let path=std::env::temp_dir().join(format!("starstack-fits-stream-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&bytes).unwrap(); }
        let mut stream=FitsStream::open(&path).unwrap();
        let mut rgb=[[0.0;3];2]; let mut mask=[0u8;2];
        stream.read_band(1,2,&mut rgb,&mut mask).unwrap();
        assert_eq!(rgb,[[3.0;3],[4.0;3]]); assert_eq!(mask,[1,1]);
        let _=std::fs::remove_file(path);
    }

    #[test] fn planar_band_reader_matches_interleaved_reader_for_rgb_and_mask() {
        use std::io::Write;
        let mut payload=Vec::new();
        for value in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0] { payload.extend(value.to_bits().to_be_bytes()); }
        let bytes=fixture(-32,&[2,1,3],"TOP-DOWN",&[],&payload);
        let path=std::env::temp_dir().join(format!("starstack-fits-planar-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&bytes).unwrap(); }
        let mut planar=FitsStream::open(&path).unwrap();
        let mut interleaved=FitsStream::open(&path).unwrap();
        let (mut r,mut g,mut b,mut mask)=(vec![0.0;2],vec![0.0;2],vec![0.0;2],vec![0u8;2]);
        let (mut rgb,mut old_mask)=(vec![[0.0;3];2],vec![0u8;2]);
        planar.read_band_planes(0,1,&mut r,&mut g,&mut b,&mut mask).unwrap();
        interleaved.read_band(0,1,&mut rgb,&mut old_mask).unwrap();
        assert_eq!(mask,old_mask);
        for i in 0..2 { assert_eq!([r[i],g[i],b[i]],rgb[i]); }
        let _=std::fs::remove_file(path);
    }

    #[test] fn planar_band_reader_rejects_short_output_planes() {
        use std::io::Write;
        let bytes=fixture(16,&[2,1],"TOP-DOWN",&[],&[0,1,0,2]);
        let path=std::env::temp_dir().join(format!("starstack-fits-short-plane-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&bytes).unwrap(); }
        let mut stream=FitsStream::open(&path).unwrap();
        let (mut r,mut g,mut b,mut mask)=(vec![0.0;1],vec![0.0;2],vec![0.0;2],vec![0u8;2]);
        assert!(stream.read_band_planes(0,1,&mut r,&mut g,&mut b,&mut mask).is_err());
        let _=std::fs::remove_file(path);
    }

    #[test] fn stream_marks_integer_blank_invalid() {
        use std::io::Write;
        let payload=[0x80,0x00,0x00,0x07];
        let bytes=fixture(16,&[2,1],"TOP-DOWN",&[("BLANK","-32768")],&payload);
        let path=std::env::temp_dir().join(format!("starstack-fits-blank-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&bytes).unwrap(); }
        let mut stream=FitsStream::open(&path).unwrap();
        let mut rgb=[[0.0;3];2]; let mut mask=[0u8;2];
        stream.read_band(0,1,&mut rgb,&mut mask).unwrap();
        assert_eq!(mask,[0,1]); assert!(rgb[0][0].is_nan()); assert_eq!(rgb[1],[7.0;3]);
        let _=std::fs::remove_file(path);
    }

    #[test] fn rejects_malformed_or_out_of_range_blank() {
        let malformed=fixture(16,&[1,1],"TOP-DOWN",&[("BLANK","not-an-int")],&[0,1]);
        assert!(decode_primary(&malformed).is_err());
        let out_of_range=fixture(16,&[1,1],"TOP-DOWN",&[("BLANK","40000")],&[0,1]);
        assert!(decode_primary(&out_of_range).is_err());
    }

    #[test] fn full_and_stream_readers_agree_on_float_nonfinite_pixels() {
        use std::io::Write;
        let nan = f32::NAN.to_bits().to_be_bytes();
        let inf = f32::INFINITY.to_bits().to_be_bytes();
        let good = 12.5f32.to_bits().to_be_bytes();
        let mut payload = Vec::new(); payload.extend(nan); payload.extend(inf); payload.extend(good);
        let bytes = fixture(-32, &[3,1], "TOP-DOWN", &[], &payload);
        let full = decode_primary(&bytes).unwrap();
        assert_eq!(full.invalid_pixels, 2);
        assert!(full.rgb[0].iter().all(|v| v.is_nan()));
        assert!(full.rgb[1].iter().all(|v| v.is_nan()));
        assert_eq!(full.rgb[2], [12.5;3]);
        let path=std::env::temp_dir().join(format!("starstack-fits-float-mask-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&bytes).unwrap(); }
        let mut stream=FitsStream::open(&path).unwrap();
        let mut rgb=[[0.0;3];3]; let mut mask=[0u8;3];
        stream.read_band(0,1,&mut rgb,&mut mask).unwrap();
        assert_eq!(mask,[0,0,1]);
        assert!(rgb[0].iter().all(|v| v.is_nan()));
        assert!(rgb[1].iter().all(|v| v.is_nan()));
        assert_eq!(rgb[2], [12.5;3]);
        let _=std::fs::remove_file(path);
    }

    #[test] fn rgb_pixel_is_invalid_when_any_plane_is_nonfinite() {
        use std::io::Write;
        let mut payload=Vec::new();
        payload.extend(1.0f32.to_bits().to_be_bytes());
        payload.extend(f32::NAN.to_bits().to_be_bytes());
        payload.extend(3.0f32.to_bits().to_be_bytes());
        let bytes=fixture(-32,&[1,1,3],"TOP-DOWN",&[],&payload);
        let full=decode_primary(&bytes).unwrap();
        assert_eq!(full.invalid_pixels,1);
        assert!(full.rgb[0].iter().all(|v| v.is_nan()));
        let path=std::env::temp_dir().join(format!("starstack-fits-rgb-mask-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&bytes).unwrap(); }
        let mut stream=FitsStream::open(&path).unwrap();
        let mut rgb=[[0.0;3];1]; let mut mask=[1u8;1];
        stream.read_band(0,1,&mut rgb,&mut mask).unwrap();
        assert_eq!(mask,[0]); assert!(rgb[0].iter().all(|v| v.is_nan()));
        let _=std::fs::remove_file(path);
    }

    #[test] fn rejects_rgb_total_pixel_limit_overflow() {
        // The dimensions fit the per-plane limit but exceed the total RGB limit.
        let mut h=Vec::new();
        h.extend(card("SIMPLE","T")); h.extend(card("BITPIX","8")); h.extend(card("NAXIS","3"));
        h.extend(card("NAXIS1","20000")); h.extend(card("NAXIS2","20000")); h.extend(card("NAXIS3","3"));
        let mut end=[b' ';80]; end[..8].copy_from_slice(b"END     "); h.extend(end);
        while h.len()%BLOCK!=0 { h.push(b' '); }
        let path=std::env::temp_dir().join(format!("starstack-fits-limit-{}.fits",std::process::id()));
        { let mut f=std::fs::File::create(&path).unwrap(); f.write_all(&h).unwrap(); }
        assert!(FitsStream::open(&path).is_err());
        assert!(decode_primary(&h).is_err());
        let _=std::fs::remove_file(path);
    }

    #[test] fn engine_scale_by_container_and_float_range() {
        let tmp=|n:&str,b:Vec<u8>|{let p=std::env::temp_dir().join(format!("starstack-fits-scale-{}-{}.fits",n,std::process::id()));{let mut f=std::fs::File::create(&p).unwrap();f.write_all(&b).unwrap();}p};
        let u16=tmp("u16",fixture(16,&[1,1],"TOP-DOWN",&[("BZERO","32768")],&[0x7f,0xff]));
        assert!((FitsStream::open(&u16).unwrap().engine_scale().unwrap()-1.0/65535.0).abs()<1e-9);
        let s16=tmp("s16",fixture(16,&[1,1],"TOP-DOWN",&[],&[0x7f,0xff]));
        assert!((FitsStream::open(&s16).unwrap().engine_scale().unwrap()-1.0/32767.0).abs()<1e-9);
        let f01=tmp("f01",fixture(-32,&[1,1],"TOP-DOWN",&[],&0.8f32.to_be_bytes()));
        assert_eq!(FitsStream::open(&f01).unwrap().engine_scale().unwrap(),1.0);
        let fadu=tmp("fadu",fixture(-32,&[1,1],"TOP-DOWN",&[],&40000.0f32.to_be_bytes()));
        assert!((FitsStream::open(&fadu).unwrap().engine_scale().unwrap()-1.0/65535.0).abs()<1e-9);
        let fbig=tmp("fbig",fixture(-32,&[1,1],"TOP-DOWN",&[],&1.0e6f32.to_be_bytes()));
        assert!((FitsStream::open(&fbig).unwrap().engine_scale().unwrap()-1.0e-6).abs()<1e-10);
        for p in [u16,s16,f01,fadu,fbig]{let _=std::fs::remove_file(p);}
    }

}
