use std::path::Path;

const MANIFEST_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="amd64" name="KuLite.Player" type="win32"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <asmv3:application>
    <asmv3:windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </asmv3:windowsSettings>
  </asmv3:application>
</assembly>"#;

/// 生成现代 4×4 超采样抗锯齿圆角 Squircle 渐变声波图标（32-bit BGRA DIB，适配 Windows RT_ICON）
fn render_icon_dib(size: u32) -> Vec<u8> {
    let w = size as usize;
    let h = size as usize;
    let bars: [(f32, f32); 5] = [
        (0.24, 0.24),
        (0.37, 0.44),
        (0.50, 0.60),
        (0.63, 0.40),
        (0.76, 0.26),
    ];

    // 1. 生成顶向下 BGRA 像素
    let mut top_down = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (x as f32 + (sx as f32 + 0.5) * 0.25) / w as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) * 0.25) / h as f32;
                    let dx = (u - 0.5).abs() / 0.475;
                    let dy = (v - 0.5).abs() / 0.475;
                    let d = (dx.powf(4.5) + dy.powf(4.5)).powf(1.0 / 4.5);
                    if d > 1.0 {
                        continue;
                    }
                    let t = (u * 0.55 + v * 0.45).clamp(0.0, 1.0);
                    let mut r = 56.0 + (79.0 - 56.0) * t;
                    let mut g = 196.0 + (82.0 - 196.0) * t;
                    let mut b = 250.0 + (242.0 - 250.0) * t;
                    let sheen = ((1.0 - v * 1.9).clamp(0.0, 1.0)).powf(2.0) * 0.28;
                    r += (255.0 - r) * sheen;
                    g += (255.0 - g) * sheen;
                    b += (255.0 - b) * sheen;

                    let mut on_bar = false;
                    let half_w = if size <= 16 { 0.044f32 } else { 0.036f32 };
                    for &(bx, bh) in &bars {
                        let half_h = bh * 0.5;
                        let cx = (u - bx).abs();
                        let cy = (v - 0.5).abs();
                        let inner_h = (half_h - half_w).max(0.0);
                        if cx <= half_w && cy <= inner_h {
                            on_bar = true;
                            break;
                        }
                        let cap_dy = cy - inner_h;
                        if cap_dy >= 0.0 && cx * cx + cap_dy * cap_dy <= half_w * half_w {
                            on_bar = true;
                            break;
                        }
                    }
                    if on_bar {
                        r = 255.0;
                        g = 255.0;
                        b = 255.0;
                    }
                    acc_r += r;
                    acc_g += g;
                    acc_b += b;
                    acc_a += 255.0;
                }
            }
            let idx = (y * w + x) * 4;
            let a = (acc_a / 16.0).round().clamp(0.0, 255.0) as u8;
            if a > 0 {
                let denom = acc_a / 255.0;
                top_down[idx] = (acc_b / denom).round().clamp(0.0, 255.0) as u8;
                top_down[idx + 1] = (acc_g / denom).round().clamp(0.0, 255.0) as u8;
                top_down[idx + 2] = (acc_r / denom).round().clamp(0.0, 255.0) as u8;
                top_down[idx + 3] = a;
            }
        }
    }

    // 2. 写入 BITMAPINFOHEADER (40B) + 底向上 XOR BGRA + 底向上 1bpp AND 掩码
    let and_stride = ((w + 31) / 32) * 4;
    let xor_bytes = w * h * 4;
    let and_bytes = and_stride * h;
    let mut dib = Vec::with_capacity(40 + xor_bytes + and_bytes);
    let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
    let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());

    push_u32(&mut dib, 40); // biSize
    push_u32(&mut dib, size); // biWidth
    push_u32(&mut dib, size * 2); // biHeight (XOR + AND)
    push_u16(&mut dib, 1); // biPlanes
    push_u16(&mut dib, 32); // biBitCount
    push_u32(&mut dib, 0); // BI_RGB
    push_u32(&mut dib, (xor_bytes + and_bytes) as u32); // biSizeImage
    push_u32(&mut dib, 0); // XPelsPerMeter
    push_u32(&mut dib, 0); // YPelsPerMeter
    push_u32(&mut dib, 0); // ClrUsed
    push_u32(&mut dib, 0); // ClrImportant

    for y in (0..h).rev() {
        let row_start = y * w * 4;
        dib.extend_from_slice(&top_down[row_start..row_start + w * 4]);
    }
    for y in (0..h).rev() {
        let mut mask_row = vec![0u8; and_stride];
        for x in 0..w {
            let a = top_down[(y * w + x) * 4 + 3];
            if a == 0 {
                mask_row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        dib.extend_from_slice(&mask_row);
    }
    dib
}

fn build_group_icon_dir(entries: &[(u32, u16, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + entries.len() * 14);
    out.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (ICON)
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes()); // idCount
    for &(size, res_id, byte_len) in entries {
        let dim = if size >= 256 { 0u8 } else { size as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(byte_len as u32).to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&res_id.to_le_bytes()); // nID
    }
    out
}

/// 纯 Rust 生成标准 x86_64 COFF `.rsrc` 目标文件，一次同时嵌入：
/// - RT_ICON (3): 16×16、32×32、64×64 超采样抗锯齿应用图标
/// - RT_GROUP_ICON (14): ID=1 资源管理器/任务栏/窗口主图标
/// - RT_MANIFEST (24): ID=1 Windows 11 ComCtl32 v6 + PerMonitorV2 + UTF-8 清单
/// 零 windres/rc.exe 外部工具依赖！
fn build_rsrc_coff_x64(groups: &[(u32, Vec<(u32, u32, Vec<u8>)>)]) -> Vec<u8> {
    let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
    let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());

    // 计算目录表尺寸（按 Level 1 -> Level 2 -> Level 3 -> Data Entries -> Raw Payloads 线性排布）
    let type_count = groups.len();
    let total_items: usize = groups.iter().map(|(_, items)| items.len()).sum();

    let l1_size = 16 + type_count * 8;
    let mut l2_offsets = Vec::with_capacity(type_count);
    let mut cursor = l1_size;
    for (_, items) in groups {
        l2_offsets.push(cursor as u32);
        cursor += 16 + items.len() * 8;
    }

    let mut l3_offsets = Vec::with_capacity(total_items);
    for _ in 0..total_items {
        l3_offsets.push(cursor as u32);
        cursor += 16 + 8; // 每个 (Type, ID) 下 1 个语言目录项 (Lang=0x0409)
    }

    let data_entries_base = cursor as u32;
    cursor += total_items * 16;

    let mut payload_offsets = Vec::with_capacity(total_items);
    let mut payload_sizes = Vec::with_capacity(total_items);
    for (_, items) in groups {
        for (_, _, data) in items {
            payload_offsets.push(cursor as u32);
            payload_sizes.push(data.len() as u32);
            cursor += data.len();
            while cursor % 4 != 0 {
                cursor += 1;
            }
        }
    }

    let mut rsrc = Vec::with_capacity(cursor);
    // Level 1: Type Directory (要求 ID 升序)
    push_u32(&mut rsrc, 0);
    push_u32(&mut rsrc, 0);
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, type_count as u16);
    for (ti, (res_type, _)) in groups.iter().enumerate() {
        push_u32(&mut rsrc, *res_type);
        push_u32(&mut rsrc, 0x8000_0000 | l2_offsets[ti]);
    }

    // Level 2: ID Directories
    let mut flat_idx = 0usize;
    for (_, items) in groups {
        push_u32(&mut rsrc, 0);
        push_u32(&mut rsrc, 0);
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, items.len() as u16);
        for (res_id, _, _) in items {
            push_u32(&mut rsrc, *res_id);
            push_u32(&mut rsrc, 0x8000_0000 | l3_offsets[flat_idx]);
            flat_idx += 1;
        }
    }

    // Level 3: Language Directories (Lang = 0x0409)
    for i in 0..total_items {
        push_u32(&mut rsrc, 0);
        push_u32(&mut rsrc, 0);
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 1);
        push_u32(&mut rsrc, 0x0409);
        push_u32(&mut rsrc, data_entries_base + (i as u32) * 16);
    }

    // IMAGE_RESOURCE_DATA_ENTRY 数组 + 记录需要 ADDR32NB 重定位的偏移
    let mut reloc_offsets = Vec::with_capacity(total_items);
    let mut idx = 0usize;
    for (_, items) in groups {
        for (_, code_page, _) in items {
            reloc_offsets.push(rsrc.len() as u32);
            push_u32(&mut rsrc, payload_offsets[idx]); // OffsetToData
            push_u32(&mut rsrc, payload_sizes[idx]); // Size
            push_u32(&mut rsrc, *code_page); // CodePage
            push_u32(&mut rsrc, 0); // Reserved
            idx += 1;
        }
    }

    // Raw Payloads（4 字节对齐）
    for (_, items) in groups {
        for (_, _, data) in items {
            rsrc.extend_from_slice(data);
            while rsrc.len() % 4 != 0 {
                rsrc.push(0);
            }
        }
    }

    let raw_data_ptr = 20u32 + 40u32;
    let reloc_ptr = raw_data_ptr + rsrc.len() as u32;
    let symtab_ptr = reloc_ptr + (reloc_offsets.len() as u32) * 10u32;

    let mut obj = Vec::with_capacity(symtab_ptr as usize + 18 + 4);
    // 1. IMAGE_FILE_HEADER
    push_u16(&mut obj, 0x8664); // AMD64
    push_u16(&mut obj, 1); // NumberOfSections
    push_u32(&mut obj, 0);
    push_u32(&mut obj, symtab_ptr);
    push_u32(&mut obj, 1); // NumberOfSymbols
    push_u16(&mut obj, 0);
    push_u16(&mut obj, 0);

    // 2. IMAGE_SECTION_HEADER ".rsrc"
    obj.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut obj, 0);
    push_u32(&mut obj, 0);
    push_u32(&mut obj, rsrc.len() as u32);
    push_u32(&mut obj, raw_data_ptr);
    push_u32(&mut obj, reloc_ptr);
    push_u32(&mut obj, 0);
    push_u16(&mut obj, reloc_offsets.len() as u16);
    push_u16(&mut obj, 0);
    push_u32(&mut obj, 0x4000_0040);

    // 3. Section raw data
    obj.extend_from_slice(&rsrc);

    // 4. Relocations (IMAGE_REL_AMD64_ADDR32NB = 3)
    for &va in &reloc_offsets {
        push_u32(&mut obj, va);
        push_u32(&mut obj, 0);
        push_u16(&mut obj, 3);
    }

    // 5. Section symbol ".rsrc"
    obj.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut obj, 0);
    push_u16(&mut obj, 1);
    push_u16(&mut obj, 0);
    obj.push(3);
    obj.push(0);

    // 6. Empty string table
    push_u32(&mut obj, 4);
    obj
}

fn main() {
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let out_dir = std::env::var("OUT_DIR").unwrap();

    let ico16 = render_icon_dib(16);
    let ico32 = render_icon_dib(32);
    let ico64 = render_icon_dib(64);
    let grp = build_group_icon_dir(&[
        (16, 1, ico16.len()),
        (32, 2, ico32.len()),
        (64, 3, ico64.len()),
    ]);

    if target_env == "gnu" || target_env == "msvc" {
        // COFF .rsrc 目标文件在 GNU (ld/lld) 与 MSVC (link.exe) 下均原生受支持，同时内嵌图标与清单！
        let groups = vec![
            (
                3u32, // RT_ICON
                vec![(1u32, 0u32, ico16), (2u32, 0u32, ico32), (3u32, 0u32, ico64)],
            ),
            (
                14u32, // RT_GROUP_ICON
                vec![(1u32, 0u32, grp)],
            ),
            (
                24u32, // RT_MANIFEST
                vec![(1u32, 65001u32, MANIFEST_XML.as_bytes().to_vec())],
            ),
        ];
        let obj_path = Path::new(&out_dir).join("kulite_rsrc.o");
        let coff = build_rsrc_coff_x64(&groups);
        std::fs::write(&obj_path, coff).unwrap();
        println!("cargo:rustc-link-arg-bins={}", obj_path.display());
    }
    println!("cargo:rerun-if-changed=build.rs");
}
