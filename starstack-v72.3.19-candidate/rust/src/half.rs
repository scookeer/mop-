//! IEEE 754 半精度浮点 (fp16) 与 f32 的互转。
//! 与 Java 版 Half 逐式一致 (就近舍入, 偶数优先)。

pub fn to_float(h: u16) -> f32 {
    let h = h as u32;
    let sign = (h & 0x8000) << 16;
    let exp = (h >> 10) & 0x1F;
    let mant = h & 0x3FF;
    let bits: u32;
    if exp == 0 {
        if mant == 0 {
            bits = sign;
        } else {
            let mut m = mant;
            let mut e: i32 = -14;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3FF;
            bits = sign | (((e + 127) as u32) << 23) | (m << 13);
        }
    } else if exp == 31 {
        bits = sign | 0x7F800000 | (mant << 13);
    } else {
        bits = sign | ((exp + 112) << 23) | (mant << 13);
    }
    f32::from_bits(bits)
}

/// f32 -> fp16 位模式 (就近舍入, 偶数优先)。
pub fn to_half(f: f32) -> u16 {
    let bits = f.to_bits() as i32;
    let sign = (bits >> 16) & 0x8000;
    let mut exp = ((bits >> 23) & 0xFF) - 127 + 15;
    let mut mant = bits & 0x7FFFFF;
    if exp <= 0 {
        if exp < -10 {
            return sign as u16;
        }
        mant |= 0x800000;
        let shift = 14 - exp;
        let mut lsb = mant >> shift;
        let rem = mant & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        if rem > halfway || (rem == halfway && (lsb & 1) != 0) {
            lsb += 1;
        }
        return (sign | lsb) as u16;
    }
    if exp >= 31 {
        return (sign | 0x7C00) as u16;
    }
    let rem = mant & 0x1FFF;
    if rem > 0x1000 || (rem == 0x1000 && ((mant >> 13) & 1) != 0) {
        mant += 0x2000;
        if (mant & 0x800000) != 0 {
            mant = 0;
            exp += 1;
            if exp >= 31 {
                return (sign | 0x7C00) as u16;
            }
        }
    }
    (sign | (exp << 10) | (mant >> 13)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归: v67.2.1 在 debug 构建下 to_float 对 exp<15 的值 (< 0.5) 因 u32 下溢 panic。
    /// 遍历全部 65536 个位模式, 非 NaN 值必须无 panic 且往返一致。
    #[test]
    fn to_float_total_and_round_trips_for_all_bit_patterns() {
        for h in 0..=u16::MAX {
            let f = to_float(h);
            if f.is_nan() {
                continue;
            }
            assert_eq!(to_half(f), h, "bits {:#06x} -> {}", h, f);
        }
        assert!((to_float(to_half(0.01)) - 0.01).abs() < 1e-5);
    }
}
