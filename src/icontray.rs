//! 动态托盘图标：电池轮廓 + 电量数字（32x32 像素图标，写盘为 .ico 供托盘加载）

/// 生成带电量数字的托盘图标，返回文件路径
///
/// 颜色按电量分段：正常绿、偏低橙、低电红；数字为白色 3x5 像素字体放大 2 倍。
pub fn tray_icon_with_percent(app_dir: &std::path::Path, pct: i32, color: (u8, u8, u8)) -> String {
    let pct = pct.clamp(0, 100);
    let dir = app_dir.join("data");
    let _ = std::fs::create_dir_all(&dir);
    let name = format!("tray-{}.ico", pct);
    let path = dir.join(&name);
    let bytes = build_tray_ico(pct, color);
    let need_write = match std::fs::read(&path) {
        Ok(existing) => existing != bytes,
        Err(_) => true,
    };
    if need_write {
        let _ = std::fs::write(&path, &bytes);
    }
    // 清理旧电量文件，避免数据目录累积
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let n = ent.file_name();
            let s = n.to_string_lossy();
            if s.starts_with("tray-") && s.ends_with(".ico") && s != name {
                let _ = std::fs::remove_file(ent.path());
            }
        }
    }
    path.to_string_lossy().to_string()
}

fn build_tray_ico(pct: i32, color: (u8, u8, u8)) -> Vec<u8> {
    const W: usize = 32;
    const H: usize = 32;
    let mut px = vec![[0u8; 4]; W * H];
    let (cr, cg, cb) = color;

    // 电池主体（圆角矩形）+ 右侧电极
    for y in 0..H {
        for x in 0..W {
            let in_body = round_rect_hit(x as f32, y as f32, 0.0, 4.0, 28.0, 28.0, 6.0);
            let in_nub = round_rect_hit(x as f32, y as f32, 27.5, 10.5, 32.0, 21.5, 2.0);
            if in_body || in_nub {
                px[y * W + x] = [cr, cg, cb, 255];
            }
        }
    }

    // 像素数字（3x5 字模，放大 2 倍）
    let text = pct.to_string();
    let glyphs: Vec<[u8; 5]> = text
        .bytes()
        .filter_map(|c| digit_rows(c).copied())
        .collect();
    let scale = 2usize;
    let gw = 3 * scale;
    let gap = 2usize;
    let total_w = glyphs.len() * gw + glyphs.len().saturating_sub(1) * gap;
    let start_x = (28usize.saturating_sub(total_w)) / 2 + 1;
    let start_y = 11usize;
    for (gi, rows) in glyphs.iter().enumerate() {
        let gx0 = start_x + gi * (gw + gap);
        for (ry, row) in rows.iter().enumerate() {
            for rx in 0..3 {
                if row & (0b100 >> rx) != 0 {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let xx = gx0 + rx * scale + dx;
                            let yy = start_y + ry * scale + dy;
                            if xx < 28 && yy < H {
                                px[yy * W + xx] = [255, 255, 255, 255];
                            }
                        }
                    }
                }
            }
        }
    }

    // 写 ICO（单个 32x32 32bpp 条目，内嵌 BMP DIB）
    let xor_size = W * H * 4;
    let and_row = 4usize;
    let and_size = and_row * H;
    let mut img = Vec::with_capacity(40 + xor_size + and_size);
    img.extend_from_slice(&40u32.to_le_bytes()); // biSize
    img.extend_from_slice(&(W as i32).to_le_bytes());
    img.extend_from_slice(&((H * 2) as i32).to_le_bytes()); // XOR + AND
    img.extend_from_slice(&1u16.to_le_bytes());
    img.extend_from_slice(&32u16.to_le_bytes());
    img.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    img.extend_from_slice(&((xor_size + and_size) as u32).to_le_bytes());
    img.extend_from_slice(&[0u8; 16]); // ppm/used/important
    for y in (0..H).rev() {
        for x in 0..W {
            let p = px[y * W + x];
            img.push(p[2]); // B
            img.push(p[1]); // G
            img.push(p[0]); // R
            img.push(p[3]); // A
        }
    }
    for y in (0..H).rev() {
        let mut row = [0u8; 4];
        for x in 0..W {
            if px[y * W + x][3] < 128 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        img.extend_from_slice(&row);
    }

    let mut out = Vec::with_capacity(22 + img.len());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type icon
    out.extend_from_slice(&1u16.to_le_bytes()); // count
    out.push(W as u8);
    out.push(H as u8);
    out.push(0);
    out.push(0);
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bitcount
    out.extend_from_slice(&(img.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(&img);
    out
}

fn round_rect_hit(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if x < x0 || x >= x1 || y < y0 || y >= y1 {
        return false;
    }
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r + 0.01
}

fn digit_rows(c: u8) -> Option<&'static [u8; 5]> {
    Some(match c {
        b'0' => &[0b111, 0b101, 0b101, 0b101, 0b111],
        b'1' => &[0b010, 0b110, 0b010, 0b010, 0b111],
        b'2' => &[0b111, 0b001, 0b111, 0b100, 0b111],
        b'3' => &[0b111, 0b001, 0b111, 0b001, 0b111],
        b'4' => &[0b101, 0b101, 0b111, 0b001, 0b001],
        b'5' => &[0b111, 0b100, 0b111, 0b001, 0b111],
        b'6' => &[0b111, 0b100, 0b111, 0b101, 0b111],
        b'7' => &[0b111, 0b001, 0b010, 0b010, 0b010],
        b'8' => &[0b111, 0b101, 0b111, 0b101, 0b111],
        b'9' => &[0b111, 0b101, 0b111, 0b001, 0b111],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_ico_is_valid_icon() {
        let bytes = build_tray_ico(74, (22, 163, 74));
        assert_eq!(&bytes[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(bytes[6], 32);
        assert_eq!(bytes[18], 22);
        // 头部 22 + 40 + 32*32*4 + 32*4
        assert_eq!(bytes.len(), 22 + 40 + 32 * 32 * 4 + 32 * 4);
    }
}
