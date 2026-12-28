use std::fs;
use std::path::PathBuf;
use std::process::Command;

const EXTRA_WIN32_IMPORT_LIBS: &[&str] = &[
    "libopengl32.a",
    "libshell32.a",
    "libgdi32.a",
    "libadvapi32.a",
    "libmsimg32.a",
    "libwinspool.a",
];

/// Render a crisp 2x2-supersampled `size x size` straight-alpha BGRA Glossa seal icon
/// (cobalt rounded square, white open-folio glyph, jade corner dot).
fn render_glossa_seal_bgra(size: usize) -> Vec<u8> {
    let mut out = vec![0u8; size * size * 4];
    let cobalt = (30.0_f32, 78.0_f32, 216.0_f32);
    let jade = (94.0_f32, 234.0_f32, 212.0_f32);

    let sf = size as f32;
    let pad = (sf * (1.5 / 32.0)).max(0.75);
    let s = sf - pad * 2.0;
    let half = s * 0.5;
    let center = sf * 0.5;
    let corner_r = s * 0.24;

    let sample_pixel = |px: f32, py: f32| -> (f32, f32, f32, f32) {
        let qx = (px - center).abs() - (half - corner_r);
        let qy = (py - center).abs() - (half - corner_r);
        let sdf = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner_r;
        if sdf > 0.0 {
            return (0.0, 0.0, 0.0, 0.0);
        }

        let (mut r, mut g, mut b) = cobalt;
        let u = (px - pad) / s;
        let v = (py - pad) / s;

        if (u - 0.79).hypot(v - 0.20) <= 0.078 {
            return (jade.0, jade.1, jade.2, 1.0);
        }

        let stroke_half = if size <= 16 { 0.056 } else { 0.045 };
        let is_left_outer = (u - 0.21).abs() <= stroke_half && (0.28..=0.67).contains(&v);
        let is_right_outer = (u - 0.79).abs() <= stroke_half && (0.28..=0.67).contains(&v);
        let is_spine = (u - 0.50).abs() <= stroke_half && (0.34..=0.73).contains(&v);

        let is_top_left = (0.21..=0.45).contains(&u) && (v - 0.30).abs() <= stroke_half;
        let is_top_right = (0.55..=0.79).contains(&u) && (v - 0.30).abs() <= stroke_half;
        let is_top_arch = (0.44..=0.56).contains(&u) && {
            let t = ((u - 0.50).abs() / 0.06).min(1.0);
            (v - (0.36 - 0.06 * t)).abs() <= stroke_half
        };

        let is_bot_left = (0.21..=0.44).contains(&u) && (v - 0.65).abs() <= stroke_half;
        let is_bot_right = (0.56..=0.79).contains(&u) && (v - 0.65).abs() <= stroke_half;
        let is_bot_arch = (0.44..=0.56).contains(&u) && {
            let t = ((u - 0.50).abs() / 0.06).min(1.0);
            (v - (0.71 - 0.06 * t)).abs() <= stroke_half
        };

        let rule_half = 0.028;
        let show_rules = size >= 24;
        let is_rule1 = show_rules && (0.29..=0.42).contains(&u) && (v - 0.44).abs() <= rule_half;
        let is_rule2 = show_rules && (0.29..=0.40).contains(&u) && (v - 0.54).abs() <= rule_half;
        let is_rule3 = show_rules && (0.58..=0.71).contains(&u) && (v - 0.44).abs() <= rule_half;

        if is_left_outer
            || is_right_outer
            || is_spine
            || is_top_left
            || is_top_right
            || is_top_arch
            || is_bot_left
            || is_bot_right
            || is_bot_arch
            || is_rule1
            || is_rule2
            || is_rule3
        {
            (r, g, b) = (255.0, 255.0, 255.0);
        }

        (r, g, b, 1.0)
    };

    for y in 0..size {
        for x in 0..size {
            let mut sum_r = 0.0_f32;
            let mut sum_g = 0.0_f32;
            let mut sum_b = 0.0_f32;
            let mut sum_a = 0.0_f32;

            for sy in [0.25_f32, 0.75_f32] {
                for sx in [0.25_f32, 0.75_f32] {
                    let (r, g, b, a) = sample_pixel(x as f32 + sx, y as f32 + sy);
                    sum_r += r * a;
                    sum_g += g * a;
                    sum_b += b * a;
                    sum_a += a;
                }
            }

            let idx = (y * size + x) * 4;
            let alpha_f = sum_a * 0.25;
            if alpha_f > 1e-4 {
                out[idx] = (sum_b / sum_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (sum_g / sum_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (sum_r / sum_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = (alpha_f * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Build a single `RT_ICON` 32-bit DIB payload (BITMAPINFOHEADER + bottom-up XOR BGRA + AND mask).
fn build_rt_icon_dib(size: usize, top_down_bgra: &[u8]) -> Vec<u8> {
    let and_stride = ((size + 31) / 32) * 4;
    let xor_bytes = size * size * 4;
    let and_bytes = and_stride * size;
    let mut buf = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 bytes)
    buf.extend_from_slice(&40u32.to_le_bytes()); // biSize
    buf.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    buf.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    buf.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    buf.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    buf.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes()); // biSizeImage
    buf.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    buf.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    buf.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    buf.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up XOR pixels (BGRA)
    for y in (0..size).rev() {
        let row_start = y * size * 4;
        buf.extend_from_slice(&top_down_bgra[row_start..row_start + size * 4]);
    }

    // Bottom-up 1bpp AND mask (1 = transparent, 0 = opaque)
    for y in (0..size).rev() {
        let mut row = vec![0u8; and_stride];
        for x in 0..size {
            let alpha = top_down_bgra[(y * size + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
        buf.extend_from_slice(&row);
    }

    buf
}

fn push_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // TYPE ordinal marker
    out.extend_from_slice(&res_type.to_le_bytes()); // TYPE id
    out.extend_from_slice(&0xFFFFu16.to_le_bytes()); // NAME ordinal marker
    out.extend_from_slice(&res_id.to_le_bytes()); // NAME id
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags (MOVEABLE|PURE|DISCARDABLE)
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId (en-US)
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// Build a standard Win32 `.res` file embedding Glossa's multi-size icon as resource ID 1.
fn build_glossa_icon_res() -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const SIZES: &[usize] = &[16, 32, 48, 64, 128];

    let mut res = Vec::new();
    // Standard 32-byte empty RES header
    res.extend_from_slice(&0u32.to_le_bytes()); // DataSize = 0
    res.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize = 32
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&[0u8; 16]);

    let mut group_dir = Vec::new();
    group_dir.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group_dir.extend_from_slice(&1u16.to_le_bytes()); // idType (1 = ICO)
    group_dir.extend_from_slice(&(SIZES.len() as u16).to_le_bytes()); // idCount

    for (idx, &sz) in SIZES.iter().enumerate() {
        let icon_id = (idx + 1) as u16;
        let bgra = render_glossa_seal_bgra(sz);
        let dib = build_rt_icon_dib(sz, &bgra);
        push_res_entry(&mut res, RT_ICON, icon_id, &dib);

        let dim = if sz >= 256 { 0u8 } else { sz as u8 };
        group_dir.push(dim); // bWidth
        group_dir.push(dim); // bHeight
        group_dir.push(0); // bColorCount
        group_dir.push(0); // bReserved
        group_dir.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        group_dir.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        group_dir.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // dwBytesInRes
        group_dir.extend_from_slice(&icon_id.to_le_bytes()); // nId
    }

    push_res_entry(&mut res, RT_GROUP_ICON, 1, &group_dir);
    res
}

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    let out_dir_root = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    if target == "x86_64-pc-windows-gnullvm" {
        if let Ok(output) = Command::new(std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into()))
            .args(["--print", "sysroot"])
            .output()
        {
            if output.status.success() {
                let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let gnu_libs = PathBuf::from(sysroot)
                    .join("lib")
                    .join("rustlib")
                    .join("x86_64-pc-windows-gnu")
                    .join("lib")
                    .join("self-contained");
                let out_dir = out_dir_root.join("win32_libs");
                if gnu_libs.is_dir() && fs::create_dir_all(&out_dir).is_ok() {
                    for lib in EXTRA_WIN32_IMPORT_LIBS {
                        let src = gnu_libs.join(lib);
                        let dst = out_dir.join(lib);
                        if src.is_file() && !dst.is_file() {
                            let _ = fs::copy(&src, &dst);
                        }
                    }
                    println!("cargo:rustc-link-search=native={}", out_dir.display());
                }
            }
        }
    }

    if target.contains("windows") {
        let res_path = out_dir_root.join("glossa_icon.res");
        let res_bytes = build_glossa_icon_res();
        if fs::write(&res_path, res_bytes).is_ok() {
            println!("cargo:rustc-link-arg-bin=glossa-rs={}", res_path.display());
        }
    }

    println!("cargo:rerun-if-changed=build.rs");
}
