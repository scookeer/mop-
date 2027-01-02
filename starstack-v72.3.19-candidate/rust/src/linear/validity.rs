//! FITS/科学图像有效像素基础类型。
//!
//! 约定：有效性与像素数值分离；真实的 0.0 是有效像素，NaN/Inf 不是。
//! 该类型先提供可测试的基础操作，接入 LinearSource 与各处理阶段需单独完成。

use super::LRes;

#[derive(Clone, Debug, PartialEq)]
pub struct ValidMask {
    width: usize,
    height: usize,
    bits: Vec<u8>,
}

impl ValidMask {
    pub fn new(width: usize, height: usize, valid: bool) -> LRes<Self> {
        if width == 0 || height == 0 {
            return Err("有效像素掩码尺寸必须大于零".into());
        }
        let len = width.checked_mul(height).ok_or("有效像素掩码尺寸溢出")?;
        Ok(Self { width, height, bits: vec![if valid { 1 } else { 0 }; len] })
    }

    pub fn from_rgb(width: usize, height: usize, rgb: &[[f32; 3]]) -> LRes<Self> {
        let len = width.checked_mul(height).ok_or("有效像素掩码尺寸溢出")?;
        if width == 0 || height == 0 || rgb.len() != len {
            return Err("RGB 数据与有效像素掩码尺寸不匹配".into());
        }
        let bits = rgb.iter().map(|p| {
            if p[0].is_finite() && p[1].is_finite() && p[2].is_finite() { 1 } else { 0 }
        }).collect();
        Ok(Self { width, height, bits })
    }

    pub fn width(&self) -> usize { self.width }
    pub fn height(&self) -> usize { self.height }
    pub fn is_valid(&self, x: usize, y: usize) -> bool {
        x < self.width && y < self.height && self.bits[y * self.width + x] != 0
    }
    pub fn set(&mut self, x: usize, y: usize, valid: bool) -> LRes<()> {
        if x >= self.width || y >= self.height { return Err("有效像素掩码坐标越界".into()); }
        self.bits[y * self.width + x] = if valid { 1 } else { 0 };
        Ok(())
    }
    pub fn valid_count(&self) -> usize { self.bits.iter().filter(|&&v| v != 0).count() }
    pub fn as_bytes(&self) -> &[u8] { &self.bits }

    /// 目标像素覆盖源图像中的矩形区域。返回有效覆盖比例，不把缺失像素当黑色。
    pub fn coverage(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> LRes<f32> {
        if x0 >= x1 || y0 >= y1 || x1 > self.width || y1 > self.height {
            return Err("有效像素覆盖区域越界或为空".into());
        }
        let mut valid = 0usize;
        let total = (x1 - x0).checked_mul(y1 - y0).ok_or("有效像素覆盖面积溢出")?;
        for y in y0..y1 {
            let start = y * self.width + x0;
            valid += self.bits[start..start + (x1 - x0)].iter().filter(|&&v| v != 0).count();
        }
        Ok(valid as f32 / total as f32)
    }

    /// 双线性重采样的严格有效性：四个参与插值的邻点都必须有效。
    /// 边界坐标只允许落在像素中心范围内，避免边缘复制制造虚假有效区。
    pub fn bilinear_valid(&self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0
            || x > (self.width - 1) as f32 || y > (self.height - 1) as f32 { return false; }
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        self.is_valid(x0, y0) && self.is_valid(x1, y0)
            && self.is_valid(x0, y1) && self.is_valid(x1, y1)
    }
}

#[cfg(test)]
mod tests {
    use super::ValidMask;

    #[test]
    fn true_black_is_valid_but_non_finite_rgb_is_not() {
        let rgb = [[0.0, 0.0, 0.0], [1.0, f32::NAN, 1.0], [1.0, 1.0, f32::INFINITY]];
        let m = ValidMask::from_rgb(3, 1, &rgb).unwrap();
        assert!(m.is_valid(0, 0));
        assert!(!m.is_valid(1, 0));
        assert!(!m.is_valid(2, 0));
    }

    #[test]
    fn dimensions_and_buffer_length_are_checked() {
        assert!(ValidMask::new(0, 2, true).is_err());
        assert!(ValidMask::from_rgb(2, 2, &[[0.0; 3]]).is_err());
        assert!(ValidMask::new(usize::MAX, 2, true).is_err());
    }

    #[test]
    fn coverage_reports_fraction_not_black_level() {
        let mut m = ValidMask::new(2, 2, true).unwrap();
        m.set(1, 1, false).unwrap();
        assert!((m.coverage(0, 0, 2, 2).unwrap() - 0.75).abs() < 1e-6);
        assert_eq!(m.coverage(0, 0, 1, 1).unwrap(), 1.0);
    }

    #[test]
    fn bilinear_requires_all_supporting_samples() {
        let mut m = ValidMask::new(3, 3, true).unwrap();
        assert!(m.bilinear_valid(0.5, 0.5));
        m.set(1, 1, false).unwrap();
        assert!(!m.bilinear_valid(0.5, 0.5));
        assert!(!m.bilinear_valid(f32::NAN, 1.0));
        assert!(!m.bilinear_valid(-0.1, 1.0));
    }

    #[test]
    fn out_of_range_set_and_coverage_are_rejected() {
        let mut m = ValidMask::new(2, 2, true).unwrap();
        assert!(m.set(2, 0, false).is_err());
        assert!(m.coverage(1, 1, 3, 2).is_err());
        assert_eq!(m.valid_count(), 4);
    }
}
