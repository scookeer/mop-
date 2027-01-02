//! 带式临时文件存储 — Java 版 BandStore 的移植 (同分配器语义:
//! 空闲表最佳适配, 1MB 以上余量切分, 文件只在新区间处增长)。
//! 平面元素宽: U8=1 / U16=2 / F32=4 / U32=4 (小端)。

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub const U8: i32 = 1;
pub const U16: i32 = 2;
pub const F32: i32 = 4;
pub const U32: i32 = 4;

const IO_BAND_ROWS: i32 = 512;
static STORE_NONCE: AtomicU64 = AtomicU64::new(1);


fn checkpoint_hash(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

struct Plane {
    elem: i32,
    offset: i64,
    extent: i64,
}

pub struct BandStore {
    file: Option<File>,
    path: PathBuf,
    w: i32,
    h: i32,
    npix: i64,
    planes: Vec<Option<Plane>>,
    free_list: Vec<[i64; 2]>,
    file_end: i64,
    peak_bytes: i64,
    closed: bool,
}

pub type SRes<T> = Result<T, String>;

impl BandStore {
    pub fn new(dir: &std::path::Path, run_id: &str, w: i32, h: i32) -> SRes<BandStore> {
        if w <= 0 || h <= 0 {
            return Err(format!("BandStore 尺寸无效: {}x{}", w, h));
        }
        let npix = (w as i64)
            .checked_mul(h as i64)
            .ok_or("BandStore 像素数量溢出")?;
        if npix <= 0 || npix > (i32::MAX as i64) * 16 {
            return Err(format!("BandStore 像素数量超出安全范围: {}", npix));
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // run_id 只允许作为文件名片段，避免路径分隔符或特殊字符逃逸目录。
        let safe_id: String = run_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .take(80)
            .collect();
        let id = if safe_id.is_empty() { "run" } else { &safe_id };
        let nonce = STORE_NONCE.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("starfield_band_{}_{}_{}.tmp", id, std::process::id(), nonce));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| e.to_string())?;
        Ok(BandStore {
            file: Some(file),
            path,
            w,
            h,
            npix,
            planes: Vec::new(),
            free_list: Vec::new(),
            file_end: 0,
            peak_bytes: 0,
            closed: false,
        })
    }

    pub fn width(&self) -> i32 {
        self.w
    }
    pub fn height(&self) -> i32 {
        self.h
    }
    pub fn file_bytes(&self) -> i64 {
        self.file_end
    }
    pub fn peak_bytes(&self) -> i64 {
        self.peak_bytes
    }

    /// Returns whether a plane handle currently refers to an allocated plane.
    pub fn plane_is_allocated(&self, id: i32) -> bool {
        id >= 0 && self.planes.get(id as usize).map_or(false, |p| p.is_some())
    }

    /// Return the element width of an allocated plane. Checkpoint restoration
    /// uses this to verify that each logical accumulator slot still has the
    /// representation expected by the engine (not merely a live handle).
    pub fn plane_element_size(&self, id: i32) -> SRes<i32> {
        Ok(self.plane(id)?.elem)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn alloc(&mut self, elem_size: i32) -> SRes<i32> {
        self.alloc_internal(elem_size, false)
    }

    pub fn alloc_zeroed(&mut self, elem_size: i32) -> SRes<i32> {
        self.alloc_internal(elem_size, true)
    }

    fn alloc_internal(&mut self, elem_size: i32, zeroed: bool) -> SRes<i32> {
        if self.closed || self.file.is_none() {
            return Err("BandStore 已关闭".to_string());
        }
        if !matches!(elem_size, U8 | U16 | F32) {
            return Err(format!("不支持的平面元素大小: {}", elem_size));
        }
        let need = self.npix
            .checked_mul(elem_size as i64)
            .ok_or("BandStore 平面大小溢出")?;
        let mut best = -1i32;
        let mut best_size = i64::MAX;
        for i in 0..self.free_list.len() {
            let e = self.free_list[i];
            if e[1] >= need && e[1] < best_size {
                best_size = e[1];
                best = i as i32;
            }
        }
        let (off, ext, reused);
        if best >= 0 {
            let e = self.free_list.remove(best as usize);
            off = e[0];
            let mut ex = e[1];
            if ex - need >= (1 << 20) {
                self.free_list.push([off + need, ex - need]);
                ex = need;
            }
            ext = ex;
            reused = true;
        } else {
            off = self.file_end;
            let new_end = self.file_end.checked_add(need).ok_or("BandStore 文件偏移溢出")?;
            ext = need;
            reused = false;
            let f = self.file.as_mut().ok_or("BandStore 已关闭")?;
            f.set_len(new_end as u64).map_err(|e| e.to_string())?;
            self.file_end = new_end;
            if self.file_end > self.peak_bytes {
                self.peak_bytes = self.file_end;
            }
        }
        let id = i32::try_from(self.planes.len()).map_err(|_| "BandStore 平面数量超出索引范围")?;
        self.planes.push(Some(Plane { elem: elem_size, offset: off, extent: ext }));
        if zeroed && reused {
            self.zero_plane(id)?;
        }
        Ok(id)
    }

    pub fn free_plane(&mut self, id: i32) {
        if id < 0 || (id as usize) >= self.planes.len() {
            return;
        }
        if let Some(p) = self.planes[id as usize].take() {
            self.free_list.push([p.offset, p.extent]);
            self.coalesce_free_list();
        }
    }

    /// Merge adjacent released extents so a later larger plane can reuse the
    /// contiguous space instead of unnecessarily extending the backing file.
    fn coalesce_free_list(&mut self) {
        if self.free_list.len() < 2 {
            return;
        }
        self.free_list.sort_unstable_by_key(|extent| extent[0]);
        let mut merged: Vec<[i64; 2]> = Vec::with_capacity(self.free_list.len());
        for extent in self.free_list.drain(..) {
            if let Some(last) = merged.last_mut() {
                // Both the adjacency check and merged length remain checked:
                // allocator metadata must never silently saturate into a range
                // that could later overlap another live plane.
                let adjacent = last[0].checked_add(last[1]) == Some(extent[0]);
                let merged_len = last[1].checked_add(extent[1]);
                if adjacent {
                    if let Some(length) = merged_len {
                        last[1] = length;
                        continue;
                    }
                }
            }
            merged.push(extent);
        }
        self.free_list = merged;
    }

    pub fn zero_plane(&self, id: i32) -> SRes<()> {
        let (off, elem) = {
            let p = self.plane(id)?;
            (p.offset, p.elem)
        };
        let rows = IO_BAND_ROWS.min(self.h);
        let zero_len = (rows as usize)
            .checked_mul(self.w as usize)
            .and_then(|n| n.checked_mul(elem as usize))
            .ok_or("BandStore 清零缓冲区大小溢出")?;
        let zeros = vec![0u8; zero_len];
        let mut y0 = 0;
        while y0 < self.h {
            let rn = rows.min(self.h - y0);
            let len = (rn as usize)
                .checked_mul(self.w as usize)
                .and_then(|n| n.checked_mul(elem as usize))
                .ok_or("BandStore 清零条带大小溢出")?;
            self.write_raw(off + (y0 as i64) * (self.w as i64) * (elem as i64), &zeros[..len])?;
            y0 += rows;
        }
        Ok(())
    }

    fn plane(&self, id: i32) -> SRes<&Plane> {
        if self.closed {
            return Err("BandStore 已关闭".to_string());
        }
        match self.planes.get(id as usize) {
            Some(Some(p)) => Ok(p),
            _ => Err(format!("平面已释放: {}", id)),
        }
    }

    // v3.1.5: 定位 I/O (pread/pwrite) — &self 即可跨线程共享同一
    // BandStore 做不交叠条带的并发读写 (逐帧并行/条带累积的前提)。
    // 与原 seek+read/write 在相同偏移上逐字节等价; 平面分配/释放
    // 仍走 &mut, 只发生在串行相位。
    fn read_raw(&self, at: i64, dst: &mut [u8]) -> SRes<()> {
        let f = self.file.as_ref().ok_or("BandStore 已关闭")?;
        f.read_exact_at(dst, at as u64).map_err(|e| e.to_string())
    }

    fn write_raw(&self, at: i64, src: &[u8]) -> SRes<()> {
        let f = self.file.as_ref().ok_or("BandStore 已关闭")?;
        f.write_all_at(src, at as u64).map_err(|e| e.to_string())
    }

    fn validate_band(&self, id: i32, y0: i32, rows: i32, elem: i32, buf_len: usize) -> SRes<(i64, usize)> {
        let p = self.plane(id)?;
        if p.elem != elem {
            return Err(format!("平面元素类型不匹配: 期望 {} 字节, 实际 {} 字节", elem, p.elem));
        }
        if y0 < 0 || rows <= 0 || y0.checked_add(rows).map_or(true, |end| end > self.h) {
            return Err(format!("条带范围无效: y={}, rows={}, height={}", y0, rows, self.h));
        }
        let n = (rows as usize)
            .checked_mul(self.w as usize)
            .ok_or("条带像素数量溢出")?;
        if buf_len < n {
            return Err(format!("条带缓冲区不足: 需要 {}, 实际 {}", n, buf_len));
        }
        let byte_len = n.checked_mul(elem as usize).ok_or("条带字节数溢出")?;
        let rel = (y0 as i64)
            .checked_mul(self.w as i64)
            .and_then(|v| v.checked_mul(elem as i64))
            .ok_or("条带文件偏移溢出")?;
        let off = p.offset.checked_add(rel).ok_or("条带文件偏移溢出")?;
        if rel.checked_add(byte_len as i64).map_or(true, |end| end > p.extent) {
            return Err("条带访问超出平面范围".to_string());
        }
        Ok((off, n))
    }

    // ---------- F32 ----------
    pub fn read_band_f(&self, id: i32, y0: i32, buf: &mut [f32], rows: i32) -> SRes<()> {
        crate::progress::check();
        let (off, n) = self.validate_band(id, y0, rows, F32, buf.len())?;
        let byte_len = n.checked_mul(4).ok_or("F32 条带字节数溢出")?;
        let mut bytes = vec![0u8; byte_len];
        self.read_raw(off, &mut bytes)?;
        for j in 0..n {
            buf[j] = f32::from_le_bytes([bytes[4 * j], bytes[4 * j + 1], bytes[4 * j + 2], bytes[4 * j + 3]]);
        }
        Ok(())
    }
    pub fn write_band_f(&self, id: i32, y0: i32, buf: &[f32], rows: i32) -> SRes<()> {
        let (off, n) = self.validate_band(id, y0, rows, F32, buf.len())?;
        let byte_len = n.checked_mul(4).ok_or("F32 条带字节数溢出")?;
        let mut bytes = vec![0u8; byte_len];
        for j in 0..n {
            bytes[4 * j..4 * j + 4].copy_from_slice(&buf[j].to_le_bytes());
        }
        self.write_raw(off, &bytes)
    }

    // ---------- U16 (原始位模式) ----------
    pub fn read_band_h(&self, id: i32, y0: i32, buf: &mut [u16], rows: i32) -> SRes<()> {
        let (off, n) = self.validate_band(id, y0, rows, U16, buf.len())?;
        let byte_len = n.checked_mul(2).ok_or("U16 条带字节数溢出")?;
        let mut bytes = vec![0u8; byte_len];
        self.read_raw(off, &mut bytes)?;
        for j in 0..n {
            buf[j] = u16::from_le_bytes([bytes[2 * j], bytes[2 * j + 1]]);
        }
        Ok(())
    }
    pub fn write_band_h(&self, id: i32, y0: i32, buf: &[u16], rows: i32) -> SRes<()> {
        let (off, n) = self.validate_band(id, y0, rows, U16, buf.len())?;
        let byte_len = n.checked_mul(2).ok_or("U16 条带字节数溢出")?;
        let mut bytes = vec![0u8; byte_len];
        for j in 0..n {
            bytes[2 * j..2 * j + 2].copy_from_slice(&buf[j].to_le_bytes());
        }
        self.write_raw(off, &bytes)
    }

    // ---------- U32 / I32 ----------
    pub fn read_band_i(&self, id: i32, y0: i32, buf: &mut [i32], rows: i32) -> SRes<()> {
        let (off, n) = self.validate_band(id, y0, rows, U32, buf.len())?;
        let byte_len = n.checked_mul(4).ok_or("I32 条带字节数溢出")?;
        let mut bytes = vec![0u8; byte_len];
        self.read_raw(off, &mut bytes)?;
        for j in 0..n {
            buf[j] = i32::from_le_bytes([bytes[4 * j], bytes[4 * j + 1], bytes[4 * j + 2], bytes[4 * j + 3]]);
        }
        Ok(())
    }
    pub fn write_band_i(&self, id: i32, y0: i32, buf: &[i32], rows: i32) -> SRes<()> {
        let (off, n) = self.validate_band(id, y0, rows, U32, buf.len())?;
        let byte_len = n.checked_mul(4).ok_or("I32 条带字节数溢出")?;
        let mut bytes = vec![0u8; byte_len];
        for j in 0..n {
            bytes[4 * j..4 * j + 4].copy_from_slice(&buf[j].to_le_bytes());
        }
        self.write_raw(off, &bytes)
    }

    // ---------- U8 ----------
    pub fn read_band_b(&self, id: i32, y0: i32, buf: &mut [u8], rows: i32) -> SRes<()> {
        crate::progress::check();
        let (off, n) = self.validate_band(id, y0, rows, U8, buf.len())?;
        self.read_raw(off, &mut buf[..n])
    }
    pub fn write_band_b(&self, id: i32, y0: i32, buf: &[u8], rows: i32) -> SRes<()> {
        let (off, n) = self.validate_band(id, y0, rows, U8, buf.len())?;
        self.write_raw(off, &buf[..n])
    }


    /// 将 BandStore 的活动平面布局和底层数据保存为可恢复检查点。
    /// fingerprint 由上层提供，必须覆盖输入文件、参数和引擎版本。
    /// 文件采用流式复制，避免为大型 RAW 堆栈再分配一份同等大小的内存。
    pub fn save_checkpoint(&self, checkpoint: &std::path::Path, fingerprint: &str) -> SRes<()> {
        use std::io::{BufWriter, Write};
        if self.closed || self.file.is_none() {
            return Err("BandStore 已关闭，不能保存检查点".into());
        }
        if fingerprint.is_empty() || fingerprint.len() > 4096 {
            return Err("检查点 fingerprint 长度无效".into());
        }
        let source = self.file.as_ref().ok_or("BandStore 已关闭")?;
        source.sync_all().map_err(|e| e.to_string())?;

        let parent = checkpoint.parent().unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let nonce = STORE_NONCE.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(
            ".sfcheckpoint-{}-{}.part", std::process::id(), nonce
        ));
        let result = (|| -> SRes<()> {
            let file = OpenOptions::new().write(true).create_new(true).open(&tmp)
                .map_err(|e| e.to_string())?;
            let mut out = BufWriter::new(file);
            let mut hash = 0xcbf29ce484222325u64;
            let mut meta = Vec::new();
            meta.extend_from_slice(b"SFBSC001");
            meta.extend_from_slice(&self.w.to_le_bytes());
            meta.extend_from_slice(&self.h.to_le_bytes());
            meta.extend_from_slice(&self.file_end.to_le_bytes());
            meta.extend_from_slice(&self.peak_bytes.to_le_bytes());
            meta.extend_from_slice(&(self.planes.len() as u32).to_le_bytes());
            meta.extend_from_slice(&(self.free_list.len() as u32).to_le_bytes());
            meta.extend_from_slice(&(fingerprint.len() as u32).to_le_bytes());
            meta.extend_from_slice(fingerprint.as_bytes());
            for plane in &self.planes {
                match plane {
                    Some(p) => {
                        meta.push(1);
                        meta.extend_from_slice(&p.elem.to_le_bytes());
                        meta.extend_from_slice(&p.offset.to_le_bytes());
                        meta.extend_from_slice(&p.extent.to_le_bytes());
                    }
                    None => meta.push(0),
                }
            }
            for extent in &self.free_list {
                meta.extend_from_slice(&extent[0].to_le_bytes());
                meta.extend_from_slice(&extent[1].to_le_bytes());
            }
            out.write_all(&meta).map_err(|e| e.to_string())?;
            hash = checkpoint_hash(hash, &meta);

            let src = self.file.as_ref().ok_or("BandStore 已关闭")?;
            let mut offset = 0i64;
            let mut buf = vec![0u8; 1024 * 1024];
            while offset < self.file_end {
                let n = ((self.file_end - offset) as usize).min(buf.len());
                src.read_exact_at(&mut buf[..n], offset as u64).map_err(|e| e.to_string())?;
                out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                hash = checkpoint_hash(hash, &buf[..n]);
                offset += n as i64;
            }
            out.write_all(&hash.to_le_bytes()).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            let file = out.into_inner().map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            // 同目录 rename 保证检查点对读者呈现为旧版或完整新版，不暴露半文件。
            std::fs::rename(&tmp, checkpoint).map_err(|e| e.to_string())?;
            // 文件内容已 sync_all；再尽力同步父目录项，提升断电/系统重启后的
            // rename 持久性。部分 Android 文件系统不允许目录 fsync，因此不将
            // 目录同步失败误报为检查点写入失败（数据文件本身仍已完成同步）。
            if let Ok(dir_file) = File::open(parent) {
                let _ = dir_file.sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    /// 从检查点恢复 BandStore。任何版本、输入指纹、布局、长度或校验和不匹配
    /// 都会拒绝恢复；不会把不完整的临时文件当作有效工作平面。
    pub fn restore_checkpoint(
        dir: &std::path::Path,
        checkpoint: &std::path::Path,
        expected_fingerprint: &str,
    ) -> SRes<BandStore> {
        use std::io::{BufReader, Read, Write};
        if expected_fingerprint.is_empty() || expected_fingerprint.len() > 4096 {
            return Err("期望的检查点 fingerprint 长度无效".into());
        }
        let file = File::open(checkpoint).map_err(|e| e.to_string())?;
        let total_len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut input = BufReader::new(file);
        let mut hash = 0xcbf29ce484222325u64;
        let mut fixed = [0u8; 36];
        input.read_exact(&mut fixed).map_err(|_| "检查点头部不完整")?;
        hash = checkpoint_hash(hash, &fixed);
        if &fixed[..8] != b"SFBSC001" {
            return Err("检查点格式或版本不受支持".into());
        }
        let w = i32::from_le_bytes(fixed[8..12].try_into().unwrap());
        let h = i32::from_le_bytes(fixed[12..16].try_into().unwrap());
        let file_end = i64::from_le_bytes(fixed[16..24].try_into().unwrap());
        let peak_bytes = i64::from_le_bytes(fixed[24..32].try_into().unwrap());
        let plane_count = u32::from_le_bytes(fixed[32..36].try_into().unwrap()) as usize;
        let mut counts = [0u8; 8];
        input.read_exact(&mut counts).map_err(|_| "检查点计数信息不完整")?;
        hash = checkpoint_hash(hash, &counts);
        let free_count = u32::from_le_bytes(counts[..4].try_into().unwrap()) as usize;
        let fp_len = u32::from_le_bytes(counts[4..].try_into().unwrap()) as usize;
        if w <= 0 || h <= 0 || file_end < 0 || peak_bytes < file_end
            || plane_count > 1_000_000 || free_count > 1_000_000 || fp_len == 0 || fp_len > 4096 {
            return Err("检查点元数据超出有效范围".into());
        }
        let npix = (w as i64).checked_mul(h as i64).ok_or("检查点图像尺寸溢出")?;
        if npix <= 0 || npix > (i32::MAX as i64) * 16 {
            return Err("检查点图像尺寸超出安全范围".into());
        }
        let mut fp = vec![0u8; fp_len];
        input.read_exact(&mut fp).map_err(|_| "检查点 fingerprint 不完整")?;
        hash = checkpoint_hash(hash, &fp);
        if fp != expected_fingerprint.as_bytes() {
            return Err("检查点与当前输入/参数指纹不匹配，拒绝续算".into());
        }

        let mut planes: Vec<Option<Plane>> = Vec::with_capacity(plane_count);
        let mut ranges: Vec<(i64, i64)> = Vec::new();
        for _ in 0..plane_count {
            let mut flag = [0u8; 1];
            input.read_exact(&mut flag).map_err(|_| "检查点平面目录不完整")?;
            hash = checkpoint_hash(hash, &flag);
            match flag[0] {
                0 => planes.push(None),
                1 => {
                    let mut raw = [0u8; 20];
                    input.read_exact(&mut raw).map_err(|_| "检查点平面记录不完整")?;
                    hash = checkpoint_hash(hash, &raw);
                    let elem = i32::from_le_bytes(raw[..4].try_into().unwrap());
                    let offset = i64::from_le_bytes(raw[4..12].try_into().unwrap());
                    let extent = i64::from_le_bytes(raw[12..20].try_into().unwrap());
                    let need = npix.checked_mul(elem as i64).ok_or("检查点平面大小溢出")?;
                    if !matches!(elem, U8 | U16 | F32) || offset < 0 || extent < need
                        || offset.checked_add(extent).map_or(true, |end| end > file_end) {
                        return Err("检查点活动平面布局非法".into());
                    }
                    ranges.push((offset, offset + extent));
                    planes.push(Some(Plane { elem, offset, extent }));
                }
                _ => return Err("检查点平面标志非法".into()),
            }
        }
        let mut free_list = Vec::with_capacity(free_count);
        for _ in 0..free_count {
            let mut raw = [0u8; 16];
            input.read_exact(&mut raw).map_err(|_| "检查点空闲区目录不完整")?;
            hash = checkpoint_hash(hash, &raw);
            let offset = i64::from_le_bytes(raw[..8].try_into().unwrap());
            let extent = i64::from_le_bytes(raw[8..].try_into().unwrap());
            if offset < 0 || extent <= 0 || offset.checked_add(extent).map_or(true, |end| end > file_end) {
                return Err("检查点空闲区布局非法".into());
            }
            ranges.push((offset, offset + extent));
            free_list.push([offset, extent]);
        }
        ranges.sort_unstable_by_key(|r| r.0);
        for pair in ranges.windows(2) {
            if pair[0].1 > pair[1].0 {
                return Err("检查点平面区间重叠".into());
            }
        }
        let meta_len = 44u64 + fp_len as u64
            + planes.iter().map(|p| if p.is_some() { 21u64 } else { 1u64 }).sum::<u64>()
            + (free_count as u64) * 16;
        let expected_len = meta_len.checked_add(file_end as u64).and_then(|v| v.checked_add(8))
            .ok_or("检查点文件长度溢出")?;
        if total_len != expected_len {
            return Err("检查点文件长度与元数据不匹配".into());
        }

        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let nonce = STORE_NONCE.fetch_add(1, Ordering::Relaxed);
        let data_path = dir.join(format!("starfield_restore_{}_{}.tmp", std::process::id(), nonce));
        let mut data_file = OpenOptions::new().read(true).write(true).create_new(true)
            .open(&data_path).map_err(|e| e.to_string())?;
        let copy_result = (|| -> SRes<()> {
            let mut remaining = file_end as u64;
            let mut buf = vec![0u8; 1024 * 1024];
            while remaining > 0 {
                let n = remaining.min(buf.len() as u64) as usize;
                input.read_exact(&mut buf[..n]).map_err(|_| "检查点数据区被截断")?;
                hash = checkpoint_hash(hash, &buf[..n]);
                data_file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                remaining -= n as u64;
            }
            let mut expected = [0u8; 8];
            input.read_exact(&mut expected).map_err(|_| "检查点校验和缺失")?;
            let expected_hash = u64::from_le_bytes(expected);
            if hash != expected_hash {
                return Err("检查点校验和错误，文件可能损坏".into());
            }
            data_file.sync_all().map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(e) = copy_result {
            drop(data_file);
            let _ = std::fs::remove_file(&data_path);
            return Err(e);
        }
        let mut free_list = free_list;
        free_list.sort_unstable_by_key(|extent| extent[0]);
        Ok(BandStore {
            file: Some(data_file),
            path: data_path,
            w,
            h,
            npix,
            planes,
            free_list,
            file_end,
            peak_bytes,
            closed: false,
        })
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for BandStore {
    fn drop(&mut self) {
        self.close();
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let nonce = STORE_NONCE.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("starstack-bandstore-{}-{}-{}", label, std::process::id(), nonce))
    }

    #[test]
    fn rejects_invalid_dimensions_and_element_sizes() {
        let dir = temp_dir("invalid");
        assert!(BandStore::new(&dir, "bad", 0, 10).is_err());
        assert!(BandStore::new(&dir, "bad", 10, -1).is_err());
        let mut store = BandStore::new(&dir, "bad", 8, 8).unwrap();
        assert!(store.alloc(3).is_err());
        store.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn validates_band_ranges_and_buffer_lengths() {
        let dir = temp_dir("range");
        let mut store = BandStore::new(&dir, "range", 4, 4).unwrap();
        let plane = store.alloc_zeroed(U16).unwrap();
        let mut too_small = [0u16; 3];
        assert!(store.read_band_h(plane, 0, &mut too_small, 1).is_err());
        let mut full = [0u16; 4];
        assert!(store.read_band_h(plane, -1, &mut full, 1).is_err());
        assert!(store.read_band_h(plane, 3, &mut full, 2).is_err());
        assert!(store.read_band_f(plane, 0, &mut [0.0f32; 4], 1).is_err());
        store.close();
        let _ = std::fs::remove_dir_all(dir);
    }


    #[test]
    fn adjacent_freed_planes_are_coalesced_for_larger_reuse() {
        let dir = temp_dir("coalesce");
        let mut store = BandStore::new(&dir, "coalesce", 4, 4).unwrap();
        let a = store.alloc(U8).unwrap();
        let b = store.alloc(U8).unwrap();
        store.write_band_b(a, 0, &[0xFF; 16], 4).unwrap();
        store.write_band_b(b, 0, &[0xFF; 16], 4).unwrap();
        let before = store.file_bytes();
        store.free_plane(a);
        store.free_plane(b);
        let combined = store.alloc_zeroed(U16).unwrap();
        assert_eq!(store.file_bytes(), before);
        let mut values = [0u16; 16];
        store.read_band_h(combined, 0, &mut values, 4).unwrap();
        assert_eq!(values, [0u16; 16]);
        store.close();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn non_adjacent_freed_extents_are_not_merged() {
        let dir = temp_dir("fragmented");
        let mut store = BandStore::new(&dir, "fragmented", 4, 4).unwrap();
        let a = store.alloc(U8).unwrap();
        let live = store.alloc(U8).unwrap();
        let c = store.alloc(U8).unwrap();
        let before = store.file_bytes();
        store.free_plane(a);
        store.free_plane(c);
        // The live middle plane prevents the two holes from becoming one.
        let large = store.alloc(U16).unwrap();
        assert_eq!(store.file_bytes(), before + 32);
        store.free_plane(live);
        store.free_plane(large);
        store.close();
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn plane_element_size_reports_live_representation_and_rejects_freed_handles() {
        let dir = temp_dir("plane-element-size");
        let mut store = BandStore::new(&dir, "plane-element-size", 2, 2).unwrap();
        let bytes = store.alloc_zeroed(U8).unwrap();
        let floats = store.alloc_zeroed(F32).unwrap();
        assert_eq!(store.plane_element_size(bytes).unwrap(), U8);
        assert_eq!(store.plane_element_size(floats).unwrap(), F32);
        store.free_plane(bytes);
        assert!(store.plane_element_size(bytes).is_err());
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn checkpoint_round_trip_restores_planes_and_rejects_wrong_fingerprint() {
        let dir = temp_dir("checkpoint");
        let checkpoint = dir.join("stack.checkpoint");
        let mut store = BandStore::new(&dir, "checkpoint-source", 4, 4).unwrap();
        let plane_a = store.alloc(U16).unwrap();
        let plane_b = store.alloc(F32).unwrap();
        store.write_band_h(plane_a, 0, &(0u16..16).collect::<Vec<_>>(), 4).unwrap();
        store.write_band_f(plane_b, 0, &[0.25; 16], 4).unwrap();
        store.free_plane(plane_a);
        store.save_checkpoint(&checkpoint, "input-and-options-v1").unwrap();
        drop(store);

        assert!(BandStore::restore_checkpoint(&dir, &checkpoint, "different-input").is_err());
        let restored = BandStore::restore_checkpoint(&dir, &checkpoint, "input-and-options-v1").unwrap();
        assert_eq!(restored.width(), 4);
        assert_eq!(restored.height(), 4);
        let mut floats = [0.0f32; 16];
        restored.read_band_f(plane_b, 0, &mut floats, 4).unwrap();
        assert_eq!(floats, [0.25; 16]);
        drop(restored);

        let mut bytes = std::fs::read(&checkpoint).unwrap();
        let last_data = bytes.len() - 9;
        bytes[last_data] ^= 0x80;
        std::fs::write(&checkpoint, bytes).unwrap();
        assert!(BandStore::restore_checkpoint(&dir, &checkpoint, "input-and-options-v1").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn checkpoint_round_trip_preserves_reusable_free_extents() {
        let dir = temp_dir("checkpoint-free-list");
        let checkpoint = dir.join("stack.checkpoint");
        let mut store = BandStore::new(&dir, "checkpoint-free-list", 4, 4).unwrap();
        let first = store.alloc(U8).unwrap();
        let second = store.alloc(U8).unwrap();
        let live = store.alloc(F32).unwrap();
        store.write_band_b(first, 0, &[0xA5; 16], 4).unwrap();
        store.write_band_b(second, 0, &[0x5A; 16], 4).unwrap();
        store.write_band_f(live, 0, &[0.75; 16], 4).unwrap();
        store.free_plane(first);
        store.free_plane(second);
        let before = store.file_bytes();
        store.save_checkpoint(&checkpoint, "source-and-options-v1").unwrap();
        drop(store);

        let mut restored =
            BandStore::restore_checkpoint(&dir, &checkpoint, "source-and-options-v1").unwrap();
        assert_eq!(restored.file_bytes(), before);
        let reused = restored.alloc_zeroed(U16).unwrap();
        assert_eq!(restored.file_bytes(), before);
        let mut values = [1u16; 16];
        restored.read_band_h(reused, 0, &mut values, 4).unwrap();
        assert_eq!(values, [0u16; 16]);
        // A still-live plane must remain readable after allocator metadata recovery.
        let mut live_values = [0.0f32; 16];
        restored.read_band_f(live, 0, &mut live_values, 4).unwrap();
        assert_eq!(live_values, [0.75f32; 16]);
        drop(restored);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn checkpoint_rejects_truncation_without_leaving_restore_files() {
        let dir = temp_dir("checkpoint-truncated");
        let checkpoint = dir.join("stack.checkpoint");
        let mut store = BandStore::new(&dir, "checkpoint-truncated", 3, 3).unwrap();
        let plane = store.alloc_zeroed(F32).unwrap();
        store.write_band_f(plane, 0, &[0.5; 9], 3).unwrap();
        store.save_checkpoint(&checkpoint, "source-v1").unwrap();
        drop(store);

        let mut bytes = std::fs::read(&checkpoint).unwrap();
        bytes.truncate(bytes.len().saturating_sub(5));
        std::fs::write(&checkpoint, bytes).unwrap();
        assert!(BandStore::restore_checkpoint(&dir, &checkpoint, "source-v1").is_err());

        let leftovers = std::fs::read_dir(&dir).unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("starfield_restore_"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn band_store_paths_are_unique_and_removed_on_drop() {
        let dir = temp_dir("unique");
        let a = BandStore::new(&dir, "same/id", 2, 2).unwrap();
        let b = BandStore::new(&dir, "same/id", 2, 2).unwrap();
        assert_ne!(a.path(), b.path());
        let path = a.path().to_path_buf();
        drop(a);
        assert!(!path.exists());
        drop(b);
        let _ = std::fs::remove_dir_all(dir);
    }
}
